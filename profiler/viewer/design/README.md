# RSX IC Profiler workspace

These are browser captures of the shipping HTML viewer at 1440 × 900. Each uses a retained ICP ledger transfer. Open a trace or query a live PocketIC server to explore the same views.

- [Compute](reference-compute.png) shows an `icrc1_transfer` execution charged 1,428,474 instructions. Each green tile is sized by its recorded prepaid Wasm block cost. The selected block opens its original function and charge in the inspector. Page and API charges are accounted separately.
- [Memory](reference-memory.png) shows byte reads between captured snapshots immediately before and after the first transfer. Each square represents a 64 KiB page. The viewer preserves the native read-mask pixels and their brightness scale. The selected heap page has its own byte count at right.

## Visual conventions

Use a paper workspace, white data surfaces and one thin rule between neighboring regions. Inter gives the application and chart headings a clear hierarchy. Use small IBM Plex Mono labels for units and evidence. Both typefaces are embedded so saved reports can be read offline. Reserve forest green for navigation and the compute map. Blue and amber distinguish page reads and writes. The byte inspector uses the export’s native data, read and write palettes.

The selected execution, timeline and inspector stay in place as the workspace changes. Put detailed coordinates and raw evidence in the inspector. Keep outcomes, truncation and unavailable measurements explicit. Charts and tables support keyboard navigation and native scrolling. The dark theme uses the same structure.

## Retained sources

The Compute capture uses the first execution of `pocketic-live/trace.json`. The Memory capture uses `icp-ledger-transfer-trace.json` with the matching `icp-ledger-transfer-reads-cli.json` metadata and PNG. These recordings are held in the local development evidence archive at `/srv/shared/demo`.
