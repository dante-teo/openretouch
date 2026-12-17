# CLI test consolidation

`cargo test --locked -p openretouch` passed before (70 tests) and after (66 tests) on macOS, with zero failures or ignores in either run. Protocol went from 8 to 5 and render from 15 to 14: **4 fewer tests (5.7%)**. The overlap was in querying the same contracts and building the same kind of contact sheet, not in most of the image or project assertions. Cutting to 35 declarations by running unrelated scenarios sequentially would hide independent failures without eliminating their work.

## Removed declarations → retained coverage

- `skill_show_prints_the_installable_skill_without_writing_files` and `skill_install_writes_discovery_in_the_current_directory` → `skill_show_matches_repeatable_install_in_the_current_directory`. Plain stdout and JSON data agree, stderr is empty, and the working directory is still empty after both shows. Two installs each return the expected saved path and leave exactly the shown bytes there. Check front matter, usage, migration and discovery queries once against those bytes. The parent gets no `.agents`. Independent failure paths still exercise a Claude custom-file collision (including unchanged contents and forced replacement) and Unix symlink refusal without writing into the target.
- `advertised_top_level_commands_have_json_help` and `scoped_schema_keeps_reachable_definitions_and_omits_unrequested_variants` → `capability_categories_advertise_working_commands_and_schemas`. Query every advertised category; check JSON help for the union of detailed commands and category workflows, and `$schema` for every distinct advertised contract. Reuse the regions report for `neck` and the full photographic schema for the curve-only tag, reachable definition, cardinality and relative-size checks. These are read-only queries; JSON parse-error envelopes and literal `--json` after `--` remain separately exercised.
- `explicit_contact_sheet_import_sort_uses_project_order_in_both_directions` and `contact_sheet_orders_capture_times_and_pins_its_photo_ids` → `contact_sheet_sort_modes_preserve_photo_ids_and_pin_capture_order`. Share project creation and source images. Two imports of the same path still distinguish short/full photo IDs in caller, ascending and descending order. The dated pair still checks capture order and draft status; reissuing the pinned request after an exposure edit must return the original artifact. Neither prior case had an expected command failure.

## Why the rest stay independent

| Suite (unchanged counts unless noted) | Distinctions worth preserving |
| --- | --- |
| Project (16) | Similar imports lead to different persistent states: preset edition conflicts, frozen batch selections, relink after cache loss, concurrent receipts and rollback across photos. |
| Render (14 remaining) | Orientation pixel grids, ROI equivalence, historical export pixels, HDR rejection, cache eviction and worker selection have different oracles. |
| Retouch (18) | Mask protection and subpixel clone edits, historical dependencies, missing external files and memory-budget failures need different input geometry or asset mutation. |
| Review (6) | Shifted vs matching patches, skipped repairs, budget accounting, cache revalidation and trial history are not interchangeable findings. |
| Compound preflight (3) | Byte-preserving batch rejection, second-operation input sampling and legacy ellipse coverage test different guarantees. |
| Portrait (3) | Glare texture/color, profile clipping attribution and guarded trial reanchoring require different synthetic portraits and edits. |
| CLI unit (1) | A committed correction with a separate verification error is not a discovery or rendering success case. |

These workflows already reuse CLI invocation and decoding through `tests/common` where applicable. A shared `project create` or `import` alone is not evidence that the resulting state or regression is redundant. This comparison is based on retained assertions and passing tests, not a measured line-coverage percentage.
