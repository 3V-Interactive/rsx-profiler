# Profiler workspace references

The reference images were generated with the built-in image generation tool from
screenshots of the existing viewer containing real PocketIC traces. The process
was an initial proposal, an annotated expert critique, then a refined Memory
design and its matching Compute design. The implementation uses native HTML,
CSS, canvas and actual profiler data; these mockups are design references only.

- `reference-memory.png`: dominant byte-memory contact sheet, compact context
  strip, shared execution navigation and Summary/Details inspector.
- `reference-compute.png`: metered-block cost mosaic and linked block table,
  using the same workspace geometry.

Generated illustrations can contain incorrect units, figures or chart geometry.
Implementation follows the API evidence: 64 KiB pages, distinct heap/stable
addresses, independent value changes and logical writes, area proportional to
retained prepaid block charges, and an execution-sequence timeline. Long hashes
and raw coordinates remain available in Details. Unknown or truncated evidence
does not become zero or complete attribution.

Design principles: progressive disclosure; a stable primary tab hierarchy;
12 px body text and compact secondary labels; tabular numeric alignment; at
least 4.5:1 contrast for small text; semantic colors with labels; bounded internal
overflow; consistent page geometry across Data/Reads/Writes; keyboard focus and
tab navigation. The target desktop viewports are 1440×900 and 1366×768.

The full authoring briefs, draft, critique, and before/after captures are saved in
`/srv/shared/demo/pocketic-redesign/`.
