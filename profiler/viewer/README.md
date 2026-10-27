# Memory access viewer

The browser uses a compact **System / Memory / Compute / Executions** workspace. Selected
execution and filters persist across tabs; the execution timeline stays visible
at the bottom. Summary shows the selected page or metered block, while Details
keeps long identities, provenance and full execution metadata. Large tables and
memory views scroll within their panels.

System captures actual CPU/memory/storage observations across a run and exposes
Overview, Calls, Components, Resources and Pricing views. Scope and coverage keep
physical resources, logical charges, shared work and simulated protocol paths
distinct. Its JSON/MCP queries, compressed `.icprofile` bundles and immutable
PNG/SVG image exports also work without an existing canister trace. See the
[agent guide](agent_guide.md#whole-system-runs) and
[Rust usage](../../../packages/pocket-ic/HOWTO.md#whole-system-profiling).

Memory offers **Pages** for heap/stable access coverage and **Byte snapshots** for
explicit before/after captures. Snapshot Data, Reads and Writes share page order
and byte coordinates, with Fit and 1:1 display scales. Captures require a live
viewer; an exported trace alone does not contain committed memory bytes. Existing
snapshot IDs can be imported. Changes in Data are distinct from logical write
observations, and read/write masks must be enabled before the measured operation.

Compute's **Blocks** view includes a cost-weighted mosaic linked to the exact
block table and inspector. Tile area represents retained prepaid block charges,
independently of API/page charges; it is not elapsed time or an extra fee. A
bounded Other group represents remaining blocks, which stay in the table.

PocketIC can record which Wasm pages (64 KiB) each canister execution touches in
the heap, plus stable-memory coverage when available. This directory contains
tools to record such traces and to explore them:

- `viewer.html` is an interactive web app. The PocketIC server serves it on a separate port
  (see [Live viewer](#live-viewer)), where it shows the traces of all instances while they are
  recorded. It also works offline: the `html` command embeds traces into a copy of it, and it
  can load trace files (drag and drop or "Open trace…").
- `agent_guide.md` describes the traces and the JSON and MCP interfaces for agents. The PocketIC
  server serves it at `/llms.txt` next to the web app.
- `memory_access_viewer.py` starts and stops the recording through the HTTP interface of a
  PocketIC server, serves the live viewer, fetches recorded traces, and renders them as an
  interactive HTML page or as a video.

## Standalone computation catalog

The PocketIC binary can export its full compiled computation catalog without a running server:

```sh
pocket-ic explain > computation-catalog.json
pocket-ic explain --rule ic.memory.heap.access.v1
pocket-ic explain --compact
```

It includes charge conditions, formulas, tips, runtime source excerpts/hashes, default costs
and limits, and the accounting model and limitations. The JSON stands on its own; no Markdown
files need to accompany it. `--rule` matches an exact ID while retaining catalog metadata;
unknown IDs fail on stderr with no JSON output. The command starts no runtime or listener,
creates no port file or instance, and does not read or fetch a routing table.
Filtered output has a new `catalog_sha256` and retains `full_catalog_sha256`. The content
hash covers compact JSON excluding `catalog_sha256` itself.

These are compiled defaults and explanations, not measured execution totals or the current
configuration of an instance. Use captured trace configuration and event parameters for a run.
The same catalog is available from a running server at `/computation_catalog`, from this viewer
at `/api/computation-catalog`, and through MCP `get_computation_catalog`, without an instance.

## Memory snapshots and byte images

Enable tracing before the first capture (before installation for install activity). Capture
heap and stable memory before and after an explicit completed operation to inspect
actual bytes. These diagnostic snapshots retain immutable host PageMaps; they execute no
canister code and charge no IC instructions or cycles. They are separate from the IC's
management-canister snapshot feature. A capture observes committed state at an operation
boundary, possibly including several messages, callbacks, timers or ticks. It does not
automatically capture each traced execution or a discarded attempt's working memory.

```sh
./memory_access_viewer.py snapshot --server "$POCKET_IC_URL" --instance 0 \
  --canister "$CANISTER_ID" --label before -o before.json
# Run and await the intended call, installation, upgrade or tick boundary.
./memory_access_viewer.py snapshot --server "$POCKET_IC_URL" --instance 0 \
  --canister "$CANISTER_ID" --label after -o after.json
BEFORE=$(python3 -c 'import json; print(json.load(open("before.json"))["snapshot_id"])')
AFTER=$(python3 -c 'import json; print(json.load(open("after.json"))["snapshot_id"])')
./memory_access_viewer.py image --viewer http://127.0.0.1:8090/ \
  --snapshot-id "$AFTER" --compare-to "$BEFORE" --memory both -o call.png
```

`snapshot` uses the PocketIC **server** URL and the same `--instance`/`--canister` flags as
tracing (`--instance-id`/`--canister-id` are aliases). Its output is metadata with a snapshot
UUID, identity, state time/height, memory sizes and trace cursors; the actual memory remains
on the server. `image` uses the separate **viewer** URL and writes server-rendered PNG bytes
and a same-basename JSON sidecar (`call.json`). Both responses are fetched and validated
before writing; each file is replaced atomically. Consume the pair after the command succeeds.
No Pillow, browser or video dependencies are needed. Decimal `--start-page` values retain
their full integer precision. By default, images include every retained touched 64 KiB heap
and stable block in the capture interval, including read-only and unchanged written blocks.
Use `--attempt-id` for one physical call or `--logical-execution-id` for an install/call with
several stages. More than 256 blocks requires explicit pagination using `--page-offset`; JSON
reports `more` and the next offset. A manual window uses `--selection range --memory heap`
(or `stable`) with `--start-page` and optional `--page-count`; it can omit `--compare-to`.

Each block has 256×256 byte pixels, an `H:page` or `S:page` identifier and a thin reserved magenta
grid. The PNG has no legend, title, statistics or zoom inset. Its JSON sidecar contains the RGB
color key and interpretation text for the agent to pass separately to the viewing LLM.

For a separate byte-read mask, enable read profiling **before** the operation:

```sh
./memory_access_viewer.py start --server "$POCKET_IC_URL" --instance 0 \
  --canister "$CANISTER_ID" --read-mask --max-executions 1
# Capture before, run the call, then capture after as above.
./memory_access_viewer.py image --viewer http://127.0.0.1:8090/ \
  --snapshot-id "$AFTER" --compare-to "$BEFORE" --view reads -o reads.png
```

The mask uses the same selected blocks and pixel coordinates as the data image, including
blank blocks that were only written. Black means no recorded read; cyan is heap reads,
green is direct stable reads, and orange is native stable reads. Native takes precedence
when both stable paths cover a byte. Fixed logarithmic brightness represents per-byte read
frequency; exact counts and the palette are in `reads.json`. No byte values are rendered.
Counts describe logical Wasm/API reads, including copy sources, rather than CPU cache accesses.
Read profiling is a slower bounded diagnostic mode: inspect coverage, missing-execution,
truncation and saturation flags before interpreting black pixels as unread.

Brightness is independent of page taxes. Native first access to a 64 KiB region is charged
once per execution. Stable direct reads avoid that stable page surcharge when all overlapping
4 KiB granules are untouched; API/copy work and heap destination fees still apply. A later
disjoint read can still use the direct path. Actual page fees remain separate in the JSON.

For a write-only mask, enable `start --write-mask --max-executions 1` before the operation
and export the same snapshot pair using `image --view writes -o writes.png`. Combine
`--read-mask --write-mask` when both masks are wanted from the same execution. Rust provides
`pic.start_write_profiling(canister_id, 1)` and
`pic.start_memory_profiling(canister_id, 1, true, true)` for the combined mode; MCP
`start_profiling` accepts independent `read_mask` and `write_mask` booleans.

Write masks contain completed logical writes, including same-value writes and writes later
restored to the original value. Pink marks heap writes; orange-red marks stable writes.
Black means no observed write, and fixed logarithmic brightness shows repeats. Data, read
and write images use exactly the same selected pages and geometry. The JSON preserves exact
frequencies and declares coverage, missing executions, truncation and saturation. Successful
stores, copy/fill/init destinations, stable writes, stable-read heap destinations and validated
successful host API destination writes are covered. Contents, net changes and native dirty-page
fees are separate evidence. Existing traces without write profiling cannot reconstruct it.

One pixel represents one byte. Exact byte differences establish value changes, not reads,
same-value writes or write-then-restore activity. Unallocated addresses and newly grown memory
are distinct from allocated zero bytes. Available heap access/dirty overlays remain coarse
64 KiB evidence. Stable touch sets come from the runtime bytemap and include direct first-read
paths; a missing or truncated capture is reported explicitly. Comparison
across an upgrade can be useful, but check the module/installation identities and comparison
warnings rather than treating it as the same layout.

Snapshots share an eight-capture, 128 MiB estimated retained-delta budget across the server.
The estimate excludes checkpoint mappings and other owners and is not a process-RSS limit or
an IC memory charge. Release captures after exporting useful windows:

```sh
./memory_access_viewer.py snapshot-delete --viewer http://127.0.0.1:8090/ --snapshot-id "$BEFORE"
./memory_access_viewer.py snapshot-delete --viewer http://127.0.0.1:8090/ --snapshot-id "$AFTER"
```

Captures are lost on server restart. The metadata JSON does not contain enough data to
reconstruct an image afterward. Agents can capture and retrieve an actual MCP image using
`capture_memory_snapshot` and `get_memory_snapshot_image`; see [the agent guide](agent_guide.md#memory-snapshot-images).

## What is recorded

While tracing is enabled for a canister, PocketIC records every message execution of the
canister: update calls, (replicated and non-replicated) queries, composite queries, response
and cleanup callbacks, heartbeats, global timers, `canister_inspect_message`, the low Wasm
memory hook, and the executions of canister installations and upgrades. For each execution it
records:

| Field | Meaning |
| --- | --- |
| `sequence_number` | Order of the retained physical attempt among all canisters of the PocketIC instance. |
| `attempt` | Server-scoped physical attempt ID, completion/abort status, bounded DTS slices, exact total round work and snapshot availability flags. Absent in legacy traces. |
| `disposition` | Authoritative replica state disposition and logical execution ID; independent of the Wasm outcome. |
| `logical_executions` (trace dictionary) | Runtime-supplied message/task context keyed by logical ID; retries can share an ID. Context is captured once, including its initially observed `retry` flag. |
| `module_hash`, `module_hash_kind` | Hash of the installed Wasm and the kind of bytes hashed; an upgrade can change it. |
| `instruction_profile` | Optional bounded IC charge profile, described below. |
| `detail_truncated` | Page/profile detail was omitted by the recorder's retention limit; empty page sets then do not mean no accesses. |
| `api_type` | The type of the execution, e.g., `update`, `non replicated query`, `reply callback`, `global timer`. |
| `function` | The executed function, e.g., `canister_update transfer` or `callback (table index 3)`. |
| `call_context_id` | The call context: an update call and its response callbacks share it. |
| `time_nanos` | The time of the IC at which the execution started. |
| `instructions` | The runtime's final reported charged instruction total, after any terminal-budget adjustment. |
| `page_access_instructions` | Raw heap access/dirty debits observed at the actual memory-fee callbacks; these can exceed the final total under terminal budget clamping. |
| `outcome`, `message` | `reply`, `reject`, `no_response`, `error`, or `aborted`, with a reject/error message when available. |
| `wasm_memory_size` | The size of the heap in Wasm pages after the execution. |
| `accessed_pages` | Sorted ranges `[start, end)` of the Wasm pages that were accessed, i.e., read or written. |
| `dirty_pages` | Sorted ranges `[start, end)` of the Wasm pages that were written. A subset of `accessed_pages`. |
| `dirty_pages_tracked` | `false` for executions whose writes are not tracked, e.g., (non-replicated) queries. |

The pages are exactly those the memory tracker of the replica charges instructions for: a page is
*accessed* when it is first read or written during the execution and *dirty* when it is first
written. Because the tracker only observes the first access of each kind, it cannot tell whether a
page that was written was also read: the viewer therefore shows pages as *read* (accessed but not
written) or *written*.

The executions are kept in the RAM of the PocketIC server until they are cleared. The recorder
uses a conservative 64 MiB retention budget per PocketIC instance, shared by its canisters.
When that limit is reached it stops recording detail and tracing, keeps earlier records, and
sets `truncated`. A final record can retain its authoritative instruction total with
`detail_truncated: true`; `dropped_executions` counts records that could not be retained at all.
`dropped_instructions` preserves the authoritative instruction sum for those omitted completions
as a decimal-string `u128`. Add it to retained execution totals when analyzing the complete trace;
omitted records cannot be assigned to a function, module, outcome, or sequence filter.
`recorded_bytes` is a conservative retained-memory estimate, not an IC memory fee.
`dropped_instructions_incomplete: true` means this omitted-attempt sum is only a known subtotal:
an instruction counter was unavailable or the aggregate saturated. Do not claim full reconciliation.
Retained attempts independently report counter availability in `attempt.instructions_available`.

These are IC instruction charges, not literal Wasm operator counts or CPU time.
For successful executions without terminal budget clamping, `page_access_instructions` contributes
to `instructions`. Instruction-limit failures can report a lower final total than these raw fees;
the profile ledger retains raw debits and any identified budget adjustment. Subtracting the raw
heap fees does not isolate computation: stable-memory, system API, and other charges remain as
well as Wasm work. The 64 KiB pages in the trace are distinct from
the memory tracker's 4 KiB operating-system granules. Round times are not a timeline within a message.

Raw trace format version 2 emits 64-bit counters, timestamps, and page indices as decimal strings.
The Rust API retains `u64` fields and accepts legacy numeric input. JSON consumers must preserve
integer precision, for example with `BigInt` in JavaScript. Traces remain in RAM, so export them
before restarting the server.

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

## Recording

The PocketIC server provides the following endpoints. All of them take the canister id as JSON
`{"canister_id": "<base64 of the canister id bytes>"}`:

- `POST /instances/<instance_id>/update/start_memory_access_tracing`
- `POST /instances/<instance_id>/update/stop_memory_access_tracing` (keeps the recorded executions)
- `POST /instances/<instance_id>/read/get_memory_access_trace`
- `POST /instances/<instance_id>/update/clear_memory_access_trace`

The Rust library provides the corresponding functions `PocketIc::start_memory_access_tracing`,
`PocketIc::stop_memory_access_tracing`, `PocketIc::get_memory_access_trace`, and
`PocketIc::clear_memory_access_trace`. A trace returned by the library can be written to a file
with `serde_json::to_vec(&trace)`.

Stopping or clearing does not cancel an execution already in flight; it can finish and be
recorded afterward. When the shared retention budget is full, starting another trace or profile
reports an error; export and clear retained traces to make room.

The script does the same from the command line and accepts textual canister ids:

```sh
export POCKET_IC_URL=http://127.0.0.1:8080   # the URL of the PocketIC server
./memory_access_viewer.py start --instance 0 --canister lxzze-o7777-77777-aaaaa-cai
# ... run the workload ...
./memory_access_viewer.py fetch --instance 0 --canister lxzze-o7777-77777-aaaaa-cai -o trace.json
./memory_access_viewer.py stop --instance 0 --canister lxzze-o7777-77777-aaaaa-cai
```

`fetch --clear` first writes the export atomically, then clears only if the server process
generation, trace generation, and last sequence number still match that snapshot. If the server
restarted, executions arrived, or the trace was cleared in the meantime, the clear fails and the
saved export remains available. An older server without the required generation metadata leaves
its trace intact and reports an error.

## Instruction charge profiling

Memory tracing alone records page sets and execution totals. To collect internal block hotspots,
select an execution window through the PocketIC REST API:

```sh
curl -s -X POST "$POCKET_IC_URL/instances/0/update/start_instruction_profiling" \
  -H 'Content-Type: application/json' \
  -d '{"canister_id":"<base64 of the canister id bytes>","max_executions":20}'
```

`max_executions` defaults to 20 when omitted and must be between 1 and 10000.
The Rust equivalent is `pic.start_instruction_profiling(canister_id, 20)`.
This enables memory tracing and selects up to the next requested number of executions for
additional profiling. Ordinary memory tracing continues when that selection is exhausted;
`stop_memory_access_tracing` stops both. Fetch the result with `get_memory_access_trace` or the
existing viewer API.

A selected execution's `instruction_profile` contains:

| Field | Meaning |
| --- | --- |
| `version` | Version of the profile schema, distinct from the outer trace format. |
| `blocks` | Aggregated block hits and prepaid instruction weights, with original installed-module function indices and body-relative offsets. |
| `dynamic_charges` | Aggregated dynamic debits by available origin and charge category. |
| `api_calls` | System API counts and charged base, byte, and direct fees; physical call paths are in the separate `stacks`/`stack_charges` projection. |
| `rules` | Observed applications of runtime rules: `rule_id`, event count, and instruction total; definitions are shared in the trace's `charge_rules` dictionary. |
| `budget_events` | Actual budget-handler events with signed before/after counter values and a cause; `after` is unavailable on an error. |
| `ledger` | Categorized observed debits, the runtime's reported total, identified adjustments, and any unexplained difference. |
| `truncated`, `limitations` | Whether profile detail is incomplete and which attribution/collection limits apply. |

Block `body_offset` is relative to `FunctionBody.range().start`, including local declarations;
it is not a module-file offset or a DWARF address. `entry_weight` is already included in the block's
`weight`, and `instructions` is its aggregated charge. IC prepays metering blocks: even a hit
does not prove that every operator in the block executed before a trap. Function/block views
therefore describe **prepaid charges**, not source-line execution coverage.

The outer trace's `modules` map interns original module dictionaries once per module hash.
A dictionary contains `module_sha256`, `code_section_offset` (the Code payload start, including
the function-count LEB), module-file-relative function
`body_start`/`body_end` boundaries, original operators with IDs and weights, and block definitions
with their member `origin_ids`. It also records `instrumentation_version`,
`configuration_sha256` (the serialized instrumentation configuration), and
`instrumentation_source_sha256` (the instrumentation implementation file). The latter is not a
full-build identity; use `server_binary_hash` for the server executable. The dictionary describes
instrumentation input; injected observer operators
are excluded. A standalone profile may carry the same dictionary in its optional `module` field.
For an original operator, its installed-module file offset is `body_start + body_offset`, and
its installed Code-relative offset subtracts `code_section_offset`. These coordinates still
need an external SDK origin map before they can be matched to raw-build DWARF.

The ledger adds static, dynamic, API, stable-API, heap-page, stable-page, and other known charges
into `raw_instructions`. Check `reconciled` and `unexplained_instructions` against
`reported_instructions` and the identified `adjustment`; never label an unexplained difference
as computation. Detail truncation can make a ranking incomplete even when authoritative totals
are available. A budget event is evidence of counter handling, not by itself an accounting
adjustment. Profiling counters live outside canister heap and stable memory.

For an explanation of a recorded charge, join each `rules` row's `rule_id` to the outer
`charge_rules` dictionary, or choose **Rules** in the viewer and click a row. The immutable
dictionary is scoped to the server binary. Each definition has `version`, `id`, `title`,
`description`, `condition`, `formula`, `tip`, `charge_kind`, and `source`. A source reference
contains the runtime `file`, `symbol`, the excerpt's starting `line`, its `code`, and `sha256`
of the complete compiled source file. It explains runtime accounting, not the canister's Rust
callsite. Keep the server identity when comparing definitions across runs.

Rule `events` and `instructions` are decimal-string counters. Rule totals are a projection of
the ledger, not extra charges to add to it. Some rules record zero-charge decisions, such as a
direct stable-memory first-read path, a native fallback, or a zero-length bypass; this does not
make the complete operation free. A `tip` suggests an optimization opportunity, not guaranteed
savings. First-access and first-dirty fees depend on execution state and earlier accesses, so
validate a proposed change against the actual charged totals.

Use `module_hash` together with `module_hash_kind`. Source artifacts must match the exact
installed, uncompressed Wasm; a hash of compressed bytes cannot establish this match. Source
bundle capture, SDK origin maps, DWARF symbolization and Rust inline frames are separate artifact/analyzer work. Physical stacks and available memory first-touch origins are collected as described below. The collector retains profiling across DTS resumes and exports aborted attempts. Logical retry and commit/discard metadata comes from execution-environment hooks; a complete cross-canister causal graph remains unavailable.

Exports identify the server process with `server_generation` and, when available,
`server_binary_hash`; instance IDs alone can repeat after a restart. `trace_generation` changes
when retained records are cleared or a completed execution cannot be retained; sequence numbers
are local to a PocketIC instance.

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
physical attempt's counters, memory epoch and `attempt_id`. Each slice records scheduler work in
`round_instructions`; copy/yield overhead is included, so do not add it to the guest instruction ledger.
`total_round_instructions` remains exact even when the bounded slice list is truncated. Aborted
attempts retain available observer charges. When `memory_details_available` or `instructions_available`
is false, the corresponding required numeric/page fields are placeholders, not evidence of a zero
counter, empty access set or zero-sized heap. The viewer marks these snapshots unavailable.
`disposition.state` (`committed`, `discarded`, `not_applicable`, or `pending`) is authoritative runtime
metadata, never inferred from a Wasm reply, reject or trap. Legacy traces lack this metadata.
Use the exact **Attempt** filter or **Aborted** outcome to inspect a physical attempt.

## Live viewer

The PocketIC server can serve the web app on a separate port, together with a JSON API and an
MCP server for agents. It shows the traces of all instances of the server, including deleted
ones, and appends new executions as soon as they are recorded. Serve it

- when starting the server: `pocket-ic-server --memory-access-viewer-port 8090` or with the
  environment variable `POCKET_IC_MEMORY_ACCESS_VIEWER_PORT=8090`, which also applies to servers
  started by the PocketIC library, e.g., `POCKET_IC_MEMORY_ACCESS_VIEWER_PORT=8090 cargo test`;
- from a test: `let url = pic.start_memory_access_viewer(None);` returns its URL (at an arbitrary
  port of 127.0.0.1, or at the given one);
- from the command line: `./memory_access_viewer.py viewer --port 8090`;
- over HTTP: `POST /memory_access_viewer` with `{"port": 8090}` (and optionally `"ip_addr"`).

The viewer is served once per server; later requests return its address. If the port given
when starting the server is taken, e.g., by the viewer of another PocketIC server, the server
logs an error and runs without the viewer.

In the browser, the bar at the top picks the trace (by default the newest one, e.g., of the test
that runs last) and shows whether it is live. **Follow** keeps the newest execution selected,
**Pause** stops showing new executions, and the remaining buttons start or stop tracing the
canister, select **Profile next 20**, clear its trace (after a second click), or start tracing
another canister. The URL
`http://127.0.0.1:8090/#<instance_id>:<canister_id>` opens the trace of a canister.

While the viewer is open in a browser, it keeps the PocketIC server alive (like any other
request), so that the traces of finished tests can still be explored. A tab in the background
stops doing so after 30 minutes.

Requests that change state (starting, stopping, and clearing) are only accepted from the viewer
itself and, unless the viewer listens on a non-loopback address, only for the host name
`localhost` and IP addresses. This keeps other websites from controlling tracing, also through
DNS rebinding.

### For agents

The viewer serves a guide to the traces and to its interfaces at `/llms.txt` (also `/api`):

- `GET /api/traces` lists the instances and their traced canisters;
- `GET /api/charge-rules` returns runtime charge explanations and source excerpts for this
  server binary, without requiring an instance;
- `GET /api/computation-catalog` returns the complete standalone catalog, including default
  costs/limits and accounting-model explanations;
- `GET /api/instances/<instance_id>/canisters/<canister_id>/summary` analyzes a trace: the
  instructions per function and the raw heap-fee ratio, the most expensive
  executions, the pages accessed by the most executions, and the most active regions of the heap;
- `GET .../executions?after=<sequence_number>&limit=<n>&function=<text>` downloads executions
  incrementally;
- `GET .../profiles?top=20` includes `charge_attribution` for exclusive mapped operation costs and the explicit unmapped raw remainder. It also aggregates the selected executions' charge ledgers and ranks original
  internal functions and blocks by static prepaid charges, keeping module identities separate.
  It also aggregates rule events/charges and reports whether those explanations cover the raw ledger;
- `GET .../pages/<page>?after=<sequence_number>&limit=<n>` lists the executions that accessed a
  page, with `next_after`/`more` for pagination; `written: null` means writes were not tracked;
- `POST .../start`, `.../stop`, and `.../clear` with the body `{}` control tracing;
- `POST .../profile` with `{"max_executions":20}` selects instruction profiling.

`summary`, `executions`, and `profiles` accept `after`/`before` sequence bounds, a `function`
substring, an `outcome` (`reply`, `reject`, `no_response`, or `error`), and an exact `module_hash`.
These bounds are exclusive. Restart incremental downloads if `trace_generation` changes.

`/mcp` is an MCP server (streamable HTTP transport) with tools for the same, e.g., for Claude Code:

```sh
claude mcp add --transport http pocket-ic-memory http://127.0.0.1:8090/mcp
```

## Exploring

```sh
./memory_access_viewer.py html trace.json [more_traces.json ...] -o report.html
```

The page is self-contained and works offline. It shows:

- a filter row (execution type, function, installed module, outcome, selected range) that scopes
  everything below it;
- summary tiles (distinct pages accessed and written, pages per execution, instructions, and the
  raw heap-fee ratio, which can exceed 100% under terminal budget clamping);
- the heap as a bitmap with one square per Wasm page that some execution accessed: pages that no
  execution accessed are left out, and pages that are 64 MiB or more apart form separate groups,
  each under a caption with its address range, page count, and the gap before it. In a live
  trace, pages that are accessed for the first time are added at the end of their group so that
  the other pages keep their places ("Sort pages by address" sorts them again). Four views:
  - **Execution**: the pages read and written by the selected execution, on top of the pages
    accessed by the other executions in the range;
  - **Cumulative**: all pages read and written from the start of the range up to the selected
    execution;
  - **Heat**: how many executions in the range accessed (or wrote) each page;
  - **Recency**: how long ago each page was last accessed;
- a timeline of the pages accessed (or the instructions) per execution: click to select an
  execution, drag to select a range, and play the executions back;
- round groups based on equal IC timestamps. The table
  of executions numbers the blocks and shades every other one, the details list the other
  executions of the selected execution's block, and the timeline outlines that block (and shades
  every other block when there is room);
- details of the selected execution, including the other executions of its block and of its call
  context;
- an **IC charge profile** for the selected execution, when recorded: ranked original internal
  functions, blocks with byte-offset details, system API fees, and a categorized reconciliation
  ledger. Click an internal function to inspect its blocks. Runtime/unmapped fees, identified
  adjustments, unexplained differences, and truncation remain visible. **Rules** explains recorded
  charges and path decisions with conditions, formulas, tips, and runtime source references;
- zooming: drag a rectangle on the heap (or use "Large view", "Zoom to accessed pages", or
  "Zoom to execution") to open a large view of the pages between the rectangle's corners. The view
  lays those pages out with as many pages per row as make them as large as possible, so that they
  fill most of the screen, keeping the groups apart. In the large view, drag again to zoom further, scroll to zoom around the
  pointer, press `−` to zoom out, and step through or play the executions;
- page pinning: click a page to list the executions that accessed it and mark them on the timeline;
- tables of the functions (averages per function) and of the executions;
- a light and a dark theme, and an in-browser video recorder (WebM) that records the whole heap
  or, from the large view, the zoomed pages.

Attempt-aware traces show the recorded callback function and explicit runtime logical context.
They do not infer a caller from a reused or restored call-context ID. Legacy traces retain a
call-context grouping heuristic, e.g., `canister_update transfer ↳ reply callback`, for navigation;
the details panel labels this grouping as heuristic rather than authoritative causal evidence.

The compact, full-width layout reserves a large scrollable memory viewport and a narrow details
sidebar. Page scale and existing page positions stay fixed as live executions arrive; use
**Sort pages by address** when you want to reset their order.

## Rendering a video

```sh
./memory_access_viewer.py video trace.json -o trace.mp4 --duration 60
```

The `video` command needs `numpy`, `Pillow`, and `ffmpeg`. Useful options:

- `--mode execution|cumulative|heat|recency`: the heap view (see above; default `execution`);
- `--duration SECONDS` or `--executions-per-frame N` together with `--fps`;
- `--api TYPE` (repeatable), `--function REGEX`, `--from-seq`, `--to-seq`: filter the executions;
- `--pages START:END` or `--pages used`: only show these pages (laid out to fill the frame), e.g.
  `--pages 0:6144` for the first 384 MiB of the heap or `used` for the first to the last accessed page;
- `--width`, `--height`, `--theme dark|light`, `--columns`: the frame layout.

The output format follows the file extension (`.mp4` with H.264 or `.webm` with VP9).
In a video, the views build up over time: the execution view shows the pages accessed by the
earlier executions as context, and the heat view counts the executions up to the current one.
Rings mark the pages of executions with few page ranges so that single pages stay visible.

## Running viewer tests

Run the Python tests from the repository root:

```sh
python3 -m unittest discover -s rs/pocket_ic_server/profiling/viewer -p 'test_*.py'
```

The browser tests use Playwright installed outside the Rust workspace:

```sh
npm install --prefix /tmp/pocketic-viewer-tests playwright
/tmp/pocketic-viewer-tests/node_modules/.bin/playwright install chromium
PLAYWRIGHT_MODULE=/tmp/pocketic-viewer-tests/node_modules/playwright \
  node --test rs/pocket_ic_server/profiling/viewer/test_viewer.cjs \
    rs/pocket_ic_server/profiling/viewer/test_workspace.cjs
```

Set `CHROMIUM_PATH` to use an existing Chromium executable instead of the downloaded browser.
