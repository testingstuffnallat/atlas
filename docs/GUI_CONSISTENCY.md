# GUI consistency

Atlas chrome is built from the shared tokens and components in
`src/ui_polish.rs`. Screens use palette accessors, the spacing and
radius scales, and the shared search field, selectable row, metric,
badge, dialog, scroll and section helpers instead of local copies.
Map, data and debug categorical colours are the named exemption:
they live beside the data they encode. A guardrail test fails on new
literal chrome colours, fonts or spacing outside those exemptions,
on raw dialog windows outside `ui_polish`, and on horizontal
scrollbars anywhere. Content wraps, stacks or scales to its panel;
scrolling is vertical only.

Tabs wrap instead of clipping. Sidebars shrink to a share of the
window at narrow widths, and the Base Planning requirements
inspector collapses to a bottom strip below 980 px so the canvas
keeps usable width. The game switcher stays floating; scroll helpers
reserve clearance for it only on panels it can overlap.

Resizable sections are for long lists the user may want to cap.
Navigation groups, settings categories, Import Data groups and save
groups use plain collapsing sections. Diagram and map labels go
through the shared painted-label helpers, which truncate to their
rect and clamp inside the clip area.

## On-touch conventions

These are deliberately not sweeps. Apply them in files a change
already touches, with tests, and leave untouched code alone:

- Split oversized files and functions when a batch already works in
  them, starting with the largest UI bodies. Do not schedule a
  structural refactor on its own.
- Rename for consistency on touch. User-facing spelling is
  Australian English (catalogue, centre); internal names follow the
  surrounding module. Prefer enums with labels over stringly-typed
  group, part and action keys in new or touched code.
- Expand compressed one-liner UI pockets when touched. Shaders and
  long string literals are exempt from line-length tidying.
