# Licensing

Original IC Profiler contributions by Neutrinomic contributors are licensed
under the [MIT License](../LICENSE). This includes original profiler,
integration, tooling and documentation work to the extent the contributors
hold those rights. Upstream code and third-party material retain their own
terms. MIT does not replace the terms of copied code, upstream-derived
portions of modified files, patch context or embedded source excerpts.

The project copyright notice does not claim ownership of DFINITY's work.
Likewise, preserved DFINITY notices apply to upstream material and do not
assign ownership of original project contributions to DFINITY.

## Preserved upstream terms

The IC baseline is
[`ee8086a9773725fd1058832a9400297cf0990112`](https://github.com/dfinity/ic/tree/ee8086a9773725fd1058832a9400297cf0990112).
These files are exact copies from that revision:

| Local copy | Upstream file | Scope |
| --- | --- | --- |
| [DFINITY-IC-LICENSE.txt](../LICENSES/DFINITY-IC-LICENSE.txt) | `LICENSE` | Upstream directory selection rule and default Apache terms |
| [Apache-2.0.txt](../LICENSES/Apache-2.0.txt) | `licenses/Apache-2.0.txt` | Apache License 2.0 |
| [IC-1.0.txt](../LICENSES/IC-1.0.txt) | `licenses/IC-1.0.txt` | Internet Computer Community Source License 1.0 |
| [IC-shared-1.0.txt](../LICENSES/IC-shared-1.0.txt) | `licenses/IC-shared-1.0.txt` | Internet Computer Shared Community Source License 1.0 |
| [DFINITY-PocketIC-LICENSE.txt](../LICENSES/DFINITY-PocketIC-LICENSE.txt) | `packages/pocket-ic/LICENSE` | Upstream PocketIC client attribution and Apache terms |

Paths within those unmodified license texts refer to the upstream repository.
IC selects a file's license from the nearest `LICENSE` in its directory or an
ancestor. Several such files are symlinks to the IC Community license texts;
the root Apache default does not override them.

The [inventory](licensing-inventory.json) resolves that rule from Git objects,
including files omitted by a sparse checkout. It records 60 extracted project
additions, the 174 existing upstream paths represented in the patch series,
and 40 literal source/resource paths embedded by profiler Rust modules.
It includes source hashes, governing upstream license paths and exact license
copy hashes. Its `inventory_sha256` is SHA-256 of the compact, sorted-key JSON
object with that field omitted, encoded as UTF-8 with `ensure_ascii=false`.

All 60 addition paths are absent from the pristine baseline. An upstream
directory default recorded for an addition describes its integration
location; it does not establish that DFINITY authored that addition or that
the addition contains copied upstream code. Original project-owned content
is covered by the project's MIT grant. Any upstream-derived content remains
subject to the upstream license.

The concurrent-query service adapter at
`overlay/rs/pocket_ic_server/src/pocket_ic/concurrent_queries.rs` adapts
native PocketIC HTTP query and read-state helpers. It retains DFINITY
attribution and Apache-2.0 terms. Its original regression tests at
`overlay/rs/pocket_ic_server/tests/concurrent_queries.rs` are MIT. The
inventory records these content licenses separately from directory defaults.

Of the 174 existing patch targets, 89 resolve to Apache 2.0 and 85 to IC
Community Source 1.0. In particular, upstream portions under `rs/consensus/`,
`rs/embedders/`, `rs/execution_environment/`, `rs/memory_tracker/`,
`rs/messaging/`, `rs/replicated_state/`, `rs/state_manager/` and `rs/xnet/`
use IC Community terms. Crypto dependencies also use IC Shared terms.

Apache redistribution requires its license copy, retention of applicable
source and attribution notices, notices of changes in modified files, and
upstream `NOTICE` attribution when supplied. See [Apache §4](https://www.apache.org/licenses/LICENSE-2.0).
The IC Community licenses additionally retain source portions under their
terms, require modification notices with dates, pass through disclaimers,
and include platform limitations. Read the preserved texts for their full
conditions. This repository does not replace or waive those conditions.

The integration modifications represented by `patches/ic/` are dated
2026-10-27. When distributing applied upstream source, retain its notices
and identify changed upstream-derived files, including modification dates
where required.

## Embedded sources and binary distributions

`profiler/server/instruction_charge_rules.rs`, `computation_catalog.rs` and
`computation_catalog_notes.rs` compile source into the server and return
excerpts through JSON interfaces. The embedded-path inventory resolves 24
paths to IC Community defaults and 16 to Apache defaults at the baseline,
including project additions and viewer resources. Compiling or exporting
upstream source does not change its license. Preserve source identities,
upstream attribution and applicable terms when redistributing excerpts.

A PocketIC server binary combines project work, IC code, third-party Rust
and native dependencies, and embedded canister Wasm artifacts. Its complete
license scope cannot be described by the project's MIT license alone.
Release packages must carry `LICENSE`, `LICENSES/`, `NOTICE`, and notices
for the actual candidate's dependencies and embedded artifacts. Record the
upstream revision, profiler revision, artifact hashes and corresponding
source locations with the release; the baseline inventory is not a license
inventory for a different upstream revision.

At the baseline, dependency metadata identifies `inferno` 0.12.6 under
CDDL 1.0 and `vrl` 0.34.0, `lazy_format` 2.0.3 and `option-ext` 0.2.0 under
MPL 2.0. CDDL and MPL covered source must be made available to recipients of
covered executable components, with instructions for obtaining it. This
does not change the license of independent project files. See
[CDDL §3](https://opensource.org/license/CDDL-1.0) and
[MPL §3](https://www.mozilla.org/en-US/MPL/2.0/).

Source is available at these locations; a release's exact revisions and
source-availability notice identify the corresponding versions:

- [IC Profiler](https://github.com/Neutrinomic/ic-profiler): project source,
  integration patches and assembly scripts.
- [Pinned IC source](https://github.com/dfinity/ic/tree/ee8086a9773725fd1058832a9400297cf0990112):
  baseline upstream files and license texts; `scripts/prepare` assembles the
  pinned source with the profiler additions and patches.
- [inferno 0.12.6 source](https://docs.rs/crate/inferno/0.12.6/source/),
  [vrl 0.34.0 source](https://docs.rs/crate/vrl/0.34.0/source/),
  [lazy_format 2.0.3 source](https://docs.rs/crate/lazy_format/2.0.3/source/),
  and [option-ext 0.2.0 source](https://docs.rs/crate/option-ext/0.2.0/source/):
  baseline covered dependencies, subject to the actual release graph.

Maintain this inventory when changing source, patches or the upstream pin.
For each binary release, generate the candidate's complete upstream license
inventory and third-party notices, including licenses/source information
for downloaded canister Wasms and native subcomponents. Cargo metadata alone
does not establish the exact Bazel binary contents or their complete notices.
