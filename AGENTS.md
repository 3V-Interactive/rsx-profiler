# Working in IC Profiler

- Keep implementation in `profiler/`, profiler-owned IC additions in `overlay/`,
  and contextual modifications of existing IC files in `patches/ic/`.
- Treat `upstream/ic` as pristine pinned input. Do not edit or commit profiler
  work inside it. `.build/ic` is disposable integration output, not owned source.
- Preserve the ordered `patches/ic/series` and keep each patch's native or build
  changes with the component it integrates. Avoid unrelated formatting changes.
- After changing owned source or patches, run `scripts/refresh-manifest`, review
  its digest changes, and check `scripts/refresh-manifest --check`.
- Use `scripts/prepare --force` after changing integration inputs. A clean
  preparation must reproduce the intended instrumented IC tree.
- Run the relevant checks in `docs/validation.md`. Core and viewer changes can
  be tested independently; native integration changes need the corresponding IC
  tests when the full build environment is available. Report checks not run.
- Keep logical charges separate from physical observations. Never feed host
  clocks, CPU, residency or I/O into replicated state or billing.
- Keep disabled, idle and recording modes distinct. System capture must not
  implicitly enable instruction details, byte masks or snapshots. Preserve
  bounded retention, explicit missingness and signal-handler restrictions.
- Record the IC pin, profiler commit, source/patch digests, toolchain/build
  options and actual executable hash with measurements. Historical receipts do
  not validate a new binary.
- Preserve upstream copyright and license notices when moving derived code.
