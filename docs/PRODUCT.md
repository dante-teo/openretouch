# OpenRetouch

OpenRetouch is a headless photo editor for people and AI agents. Import camera RAW and display images, develop and adjust them in a color-managed project, review individual edits, and export tagged JPEG, PNG or TIFF.

## Product principle

Prefer built-in operations when they are sufficient. Provide fine-grained primitives when higher-level operations are insufficient. Allow externally processed results to be integrated non-destructively when native capabilities cannot fulfill the user's requirements. Never make the limitations of the software the limitations of the agent.

## Install OpenRetouch

Use Homebrew on Apple Silicon or download the standalone Apple Silicon or Linux x86-64 archive. [Release downloads](https://github.com/dante-teo/openretouch/releases/latest)

```sh
brew install dante-teo/tap/openretouch
```

To build from source, use stable Rust (1.89 or newer) and Cargo. On macOS, install the Apple Command Line Tools. SQLite and Little CMS are built by Cargo. See the [third-party notices](../THIRD_PARTY_NOTICES.md) for dependency licenses.

```sh
cargo build --release --locked
# Optional installation to the Cargo bin directory:
# cargo install --path crates/cli --locked
export PATH="$PWD/target/release:$PATH"
```

## Install the Photo Retoucher skill

With `openretouch` on your PATH, run this from the folder you open in Codex.

```sh
openretouch skill install
```

This writes the bundled skill to `.agents/skills/photo-retoucher/SKILL.md` in the current folder. For Claude Code, run `openretouch skill install --agent claude` to write `.claude/skills/photo-retoucher/SKILL.md`.

The installer runs offline. Repeating an identical install succeeds. If an existing skill differs, use `--force` to replace its `SKILL.md` with the bundled version. With `--json`, the command returns the absolute file path as `result.data` with kind `saved_path`.

## Start a project

```sh
openretouch doctor
openretouch --project session.orp project create
openretouch --project session.orp import /path/to/photo.jpg
openretouch --project session.orp photos list
```

Copy imports store the unchanged source bytes within `.orp`. Reference-mode imports use `import --reference` and verify the external source against its saved hash. Directories are scanned recursively for supported JPEG, PNG, TIFF, HEIC and RAW extensions in name order. Nested `.orp` directories and symlink entries are skipped. Reimporting with a new request can create another photo with its own edit history while reusing the same copied bytes. Files and projects use UTF-8 paths.

## Commands

Run `openretouch --help`, then `openretouch <command> --help` or `openretouch <command> <subcommand> --help` for arguments, choices and defaults. `openretouch capabilities` lists available and unavailable features. Check `doctor --json` for the loaded libheif version and the raster memory budget.

| Command | Purpose |
| --- | --- |
| `doctor`, `capabilities`, `schema` | Check linked runtimes, discover features and publish JSON Schema |
| `skill install` | Install the bundled Photo Retoucher skill in the current folder |
| `project create`, `project info`, `project validate`, `project migrate-operations` | Manage a `.orp` directory and verify original bytes and revision integrity |
| `project size`, `project clean` | Measure project storage, preview reclaimable files, and apply a verified cleanup plan |
| `project package`, `project validate-package`, `project restore` | Verify and relocate a portable project directory |
| `import` | Import files or directories with optional `--reference` |
| `photos list`, `photos show`, `photos tag` | Find files and assign ratings 0–5 and flags `none`, `pick` or `reject` |
| `photos select`, `photos catalog` | Filter the catalog and set groups, tags and review status |
| `raw develop` | Reprocess the original RAW with saved, complete development settings |
| `vision models`, `install`, `check`, `analyze`, `overlay` | Inspect and run explicitly installed local CPU vision models |
| `subjects show`, `bind-role`, `bind-region`, `correct-laterality` | Review subject evidence and record per-photo confirmations |
| `masks resolve`, `show`, `list`, `boundary`, `export`, `overlay`, `effective`, `contact` | Resolve, inspect and export persistent soft masks |
| `external prepare/import/show/list/compare/align/decide/apply/inspect/evidence` | Exchange image files with external tools and review or apply editable patches |
| `op apply`, `op list`, `op add`, `op lens-profile`, `op exposure`, `op crop`, `op update`, `op move`, `op remove` | Read or edit a photo’s ordered graph |
| `references import/list/show/remove`, `samples measure/save/list/show/match` | Manage reference photos, measure colors and apply explicit tone and chroma matching |
| `presets create/import/export/validate/show/list/apply/synchronize/remove` | Capture and synchronize reusable global adjustments |
| `styles create/list/show/history/apply/set/remove/compare` | Group photographic edits, adjust a collection, and compare strengths |
| `profile` | Inspect a built-in output profile or custom ICC file |
| `history list`, `history show`, `history undo`, `history redo` | Read immutable snapshots or move the current revision pointer |
| `inspect image/roi/compare/operation/quality/clipping/contact` | Review previews, native regions, revision and operation comparisons, clipping and contact sheets |
| `review batch/inspect/trial/accept/verify` | Diagnose edits, compare corrective trials, and recheck a committed revision |
| `coords map` | Convert a subpixel point using a saved render or evidence mapping |
| `render`, `export` | Render a full editing revision, with optional delivery settings on export |
| `export-presets validate/import/list/show/save`, `watermarks import` | Manage reusable export settings and SVG watermark assets |
| `batch plan/list/show/photos/run/resume/cancel` | Freeze, inspect, execute and recover a collection workflow |
| `jobs list`, `jobs show`, `jobs verify`, `jobs cancel`, `jobs retry` | Inspect, cancel or recover persisted render work |

Photo commands accept either the short ID (`p-…`) or UUID. Render and history reads accept `--revision original`, `current`, or a revision UUID. List commands use `--limit 1..200` (default 50) and `--offset` (default 0). Photo sorting uses `imported`, `name`, `rating`, `capture-time` or `flag`, with `--descending` when needed. Capture sorting uses the camera’s recorded local EXIF time and puts missing timestamps first in ascending order. Flag order is reject, none, pick. Use `photos list --fields short_id,name,current_revision` to request selected fields.

Exposure is an absolute setting from −10 to +10 EV. An EV of `1` doubles linear-light RGB at strength `1`. Every operation has a strength from `0` to `1`. Setting crop strength below `1` moves its edges partway from the upstream image boundaries toward the requested crop. `op update --enabled false` bypasses an operation. `--index` is zero-based. Reordering, enabling or updating a crop can fail if it would put an active crop outside its upstream image.

## Select and process a collection

Set groups, tags and review together with `photos catalog PHOTO METADATA.json`. For example, use `{"groups":["portraits"],"tags":["studio"],"review":"accepted"}`. The command replaces those three catalog values. Use `photos tag` for ratings and pick or reject flags.

Use `photos select SELECTION.json --limit 50 --offset 0` and `schema collection-selection`. A filter matches all supplied fields. Lists within a field match any of their entries. An optional `exclude` removes photos that match that filter. Use full or short IDs, groups, tags, rating bounds, flags, source formats such as `jpeg`, inclusive local EXIF capture dates, current edit status, review status, operation UUIDs and types, and preset UUIDs. In JSON the capture sort is `capture_time` and dates use `YYYY:MM:DD HH:MM:SS`. Ties use import order. Each `photos select` item contains a `photo` record and its `catalog` fields.

For operation types, use the `adjustment` values from `op list PHOTO`. For example, `{"include":{"operation_types":["retouch"]}}` selects photos with a retouch operation in the current revision. Use `exclude` to omit those photos. Matching uses only the current revision’s graph, including disabled operations. The same filter applies under `selection` in a batch request.

Editing recipes use the same versioned JSON as `presets`. Use `presets create` to capture portable adjustments from an edit, `presets validate` to check an authored file, and `presets import` and `presets export` to exchange it. Preserve a slot’s UUID when changing its settings. A captured preset does not claim the source photo’s original manual operation. Check the dry run before applying back to the source photo to avoid stacking two adjustments. Use a fresh preset UUID for an intentional second application. The existing operation ID is kept when a slot updates. The default respects per-photo overrides and removed-slot decisions. The optional `sync.categories` and `sync.slots` restrict updates and `sync.reset_overrides` deliberately resets selected overrides. `presets remove PRESET PHOTO` removes recipe-owned operations. Add `--include-overrides` to remove local overrides belonging to the same preset. Semantic slots resolve subject roles separately on each photo. Bind verified regions and protections before planning. Coordinates for brushes, donor points, liquify and external patches belong to their original photo.

Inspect `schema batch-request` and prepare a request such as:

```json
{
  "selection": {"include": {"groups": ["portraits"], "min_rating": 4}},
  "recipe": {"preset": "0e5577b8-0c7b-451b-aa45-b2a806f80d0e"},
  "deliveries": [
    {"preset": "0af88058-f5a2-4674-a75a-47cb7022beba", "directory": "./delivery", "name": "{short_id}-master"}
  ]
}
```

Use your project’s preset UUIDs and existing output directories. Include a recipe, deliveries, or both. A delivery appends its preset’s extension. File names may contain ASCII letters, digits, periods, underscores and hyphens. Templates accept `{id}`, `{short_id}` and `{stem}`. Prefer an ID token when filenames may repeat. A delivery can include `overrides` entries with a `photo` ID and new `quality` and/or a complete replacement `options` object. Other photos use the saved settings.

1. Use `batch plan FILE --dry-run` to inspect selected photo UUIDs, exact inputs, planned actions, semantic dependencies, required or missing watermarks, estimated decoder bytes and path collisions. The dry run writes no edits, exports or batch record. A semantic action of `resolve` still requires validation during execution.
2. Use `batch plan FILE --request-id KEY` to save the plan. Use `batch run BATCH`. Later changes to catalog filters do not change its saved photo list. An unexpected active revision or changed role binding produces a conflict for that photo.
3. Use `batch list` for counts, `batch photos BATCH --limit 50 --offset 0` for per-photo results, and `batch show BATCH` for the full plan and result. Check `result.data.status` on the run response even when the command exits successfully.
4. Use `batch cancel BATCH` to stop between photos or deliverables. Resume after the worker exits.

The photo page is under `result.data.items`.

```sh
openretouch --json --project SOURCE.orp batch photos BATCH --limit 50 --offset 0 |
  jq '.result.data.items[] | {photo, short_id, status, result_revision, issues, error, output_errors}'
```

- `issues` describes skipped recipe slots. If a new binding is missing, a previously applied slot can stay active with its prior mask. Check `result_revision` and `applied_operations` before treating an edit as applied. After correcting a slot, create a fresh plan with `recipe.sync.slots` set to the affected slot UUIDs.
- `error` describes a photo-level failure. If a candidate makes an existing repair, mask or patch stale, the batch reports `needs_review` and leaves the previous revision active. Inspect the dependency and prepare a new plan for the affected photo. Also create a new plan after intentional changes to a pinned revision or binding.
- `output_errors` and `export_jobs` follow the order of `outputs`. After an interruption or a delivery failure with unchanged inputs, run `batch resume BATCH` or add `--photo PHOTO_UUID` to retry one photo. Resume verifies successful output checksums before reusing the existing job IDs. An already completed output whose file is missing or changed needs a new export request at an unused path.

The runner handles one photo at a time. Deliveries can reuse the same verified revision raster for resizing, sharpening and watermarking. A delivery can render separately when keeping that raster would exceed the workspace estimate. Set `OPENRETOUCH_MEMORY_MIB` to bound estimated raster allocations and `RAYON_NUM_THREADS` to limit rendering threads. The render and review caches use the [project storage budgets](#project-storage-and-cleanup). Status reports include each photo’s elapsed time and render job IDs. Recipe and export errors do not discard completed work on other photos.

### Adjust a collection with one style control

Use `styles create NAME PHOTO --operations OP_A,OP_B --expect-revision REV` to group existing independent edits on a photo. Creation keeps their order, strengths, masks, and rendered appearance. Use the returned `definition.defaults.id` for further commands. To start from portable settings, import a typed `schema preset` definition with `presets import FILE`, then run `styles apply STYLE PHOTO_A,PHOTO_B`. The preset UUID is also the style UUID. Applying again uses the same slots and operation IDs. Batch plans that reference a registered style's preset pin its shared settings alongside its edition.

First registration requires both the requested preset edition and the latest edition to support style strength. For example, if the latest edition adds a composition adjustment, `styles apply STYLE PHOTO --edition 1` can reject the registration with `unsupported`. You can still apply that composition edition through `presets apply`. Use a separate preset UUID to keep that recipe and register a photographic style alongside it.

A style supports exposure, tone, curves, white balance, levels, color, grading, reference matching, detail, masked photographic operations, semantic skin harmonization, and adaptive texture. Import a semantic preset with per-photo target regions and any reference regions, then apply it as a style. Geometry, lens corrections and other retouch tools stay individually editable in the same graph. A style has its own enabled state. Its strength is a fraction from `0` (bypass) to `1` (authored appearance). A photo override wins over its saved shared setting. An active operation then uses its own strength times the effective group strength. Exposure blends in stops, detail scales the filter amount, and the other photographic operators blend their computed color result. Curve points, temperatures, filter radii, and mask geometry keep their authored values.

Resolve and verify one subject role per photo before synchronizing localized slots. A preset can specify `"semantic":{"target":{"role":"portrait","region":"person"}}` on a photographic item. For `background` or `foreground`, set `"accept_proposals":true` to use scene segmentation from the analysis associated with that role. Review the resulting masks on every photo. To reuse a masked edit captured from a source photo, pass `--slots FILE` to `styles create` with entries from `schema style-capture`. Each entry names an `operation` and can supply a `semantic` binding for other photographs. The source keeps its existing photo-specific mask when shared parameters change. A captured masked slot without a portable binding needs that saved local mask. Add a binding in a new edition before applying that slot elsewhere.

```sh
openretouch --json --project session.orp styles compare STYLE PHOTO_A,PHOTO_B --cell 128 -o collection.png
openretouch --json --project session.orp styles compare STYLE PHOTO_A --roi 800,600,256,192 -o detail.png
openretouch --json --project session.orp styles set STYLE --strength 0.7 --expect-generation 1
openretouch --json --project session.orp styles set STYLE PHOTO_A --strength 0.4 --expect-revision REV
openretouch --json --project session.orp styles show STYLE PHOTO_A
openretouch --json --project session.orp styles set STYLE PHOTO_A --reset-strength
```

- **Set or inspect.** Omit photos to assign an absolute shared value across all current instances in one transaction. Name photos to override the strength or enabled state only there. Use `--enabled false` to bypass a style and `--reset-enabled` to inherit the saved shared state again. A shared update keeps photo overrides. For selected photos, pass guarded `schema preset-targets` JSON with `--targets FILE`, or use one photo with `--expect-revision`. `styles show STYLE PHOTO` reports the pinned settings, authored parameters, effective operation strengths, override sources, and removed slots. `styles history STYLE` lists shared generations. Photo `history undo` and `history redo` restore the full saved instance for that photo.
- **Update or remove.** For a new definition, keep the preset and slot IDs, increment `edition`, import with `--expect-edition`, and reapply to the intended photos. `op update/move/remove` records photo-specific overrides, including manual mask replacements. `styles apply --reset-operation-overrides` restores preset operation values such as strength while retaining the saved mask required by a local-only slot. The same rule applies to `recipe.sync.reset_overrides` in a batch. For selected slots, guarded targets, or a missing-region policy, use `styles apply STYLE --input FILE` with `schema semantic-preset-sync`. `styles remove STYLE PHOTO_A,PHOTO_B` removes the style-owned edits and their overrides on those photos. Independent edits remain in place.
- **Compare.** The default columns are 0%, 30%, 50%, 70%, and 100%. Set `--strengths` for other values. Each row uses one pinned photo revision, and the columns replace the group's enabled state and strength for that render. Other adjustments and masks come from the pinned photo. A native ROI accepts a single photo and uses its edited output pixel grid at 1:1. Full-image views fit each panel to a `--cell` of 128–1600 pixels. Multi-photo sheets put the photo ID and percentage on separate lines beneath each image. Use `--revision REV` for one saved revision or `--targets FILE` with `schema style-render-targets` for different revisions by photo. The job's `plan.kind.targets` and `plan.kind.strengths` give the row and column order. `artifact.mappings` describes the image bounds and photo coordinates in that order, excluding captions. Accepted revisions stay unchanged.

Strength changes use the saved masks. If an existing mask or anchored repair depends on pixels modified earlier in the graph, the usual dependency errors apply. Review that dependency before choosing new saved coverage or re-anchoring an edit.

### Reuse a qualified anatomical reshape

A recipe can declare one or more `reshapes` slots. Specify `area` as `{"type":"upper_arm","side":"left"}` or `{"type":"contour","region":{"type":"face"}}`. Contour regions also include `waist`, `upper_arm`, `forearm`, `shoulder`, `hip`, and `leg`. Specify an anatomical `side` for each except `waist` and a `segment` of `thigh` or `lower_leg` for a leg. Author the slots in `schema preset` or use `presets create NAME PHOTO --operations OP_UUID` to capture the anatomical area from an accepted reshape.

Supply one `reshape_mappings` entry per photo and slot. Put the list at the top level of the `presets synchronize` JSON, or under `recipe` in a batch request. See `schema semantic-preset-sync` or `schema batch-request` for all fields. For example:

```json
{
  "photo": "5612e875-357d-4ec1-b82e-62b6830601e4",
  "slot": "02520166-b97c-40a6-9183-236abbd45f2a",
  "subject": "5a381ada-34a3-413a-a185-4a0ad8422eda",
  "contour": [{"x": 3191, "y": 2465}],
  "inward_pixels": 8,
  "radius": 106,
  "masks": {"target": "585dd516-5b41-4279-a635-9da6e975a049"}
}
```

Use that photo’s subject, reviewed transition mask and protections, and source-oriented contour points. Confirm laterality when required and inspect each result with `retouch report` and a native `retouch inspect` crop. A batch plan records the mapping and its analysis and mask identities. Execution uses the same landmark, contour and deformation checks as a direct reshape. Missing or unusable mappings produce slot-level issues with the affected anatomical area. The batch preserves prior accepted slots and local overrides. Reapplying a mapping updates the same operation, and identical mappings keep the existing revision when the result is unchanged. When updating several existing shapes on the same photo, supply all affected mappings so each can be requalified in graph order.

Use `batch plan FILE --run --request-id ID` to persist and execute the same frozen recipe and delivery plan in one command. The default receipt includes counts, output progress and up to 20 incomplete-photo summaries. Use `batch photos BATCH` to page through all results and `batch resume BATCH --photo PHOTO` to retry one photo by short ID or UUID. A saved plan can be resumed after interruption without applying the same recipe twice.

## Prepare professional deliveries

Use `export PHOTO --revision REV -o NEW.tiff` for a full-resolution 16-bit master. JPEG defaults to 8 bits, quality 90 and an opaque black matte. PNG and TIFF default to 16 bits and keep straight alpha. The original and edit graph stay intact when you export resized, sharpened or watermarked copies.

Use `schema export-options` and `export PHOTO -o NEW.EXT --settings OPTIONS.json` for one-off settings. Use `schema export-preset` and `export-presets import PRESET.json` for a saved definition. A preset has a UUID, a name, version 1, a format, optional quality and an options object. `export PHOTO -o NEW.EXT --preset UUID` uses the saved definition. Use `export-presets save UUID NEW.json` to exchange it. Import each referenced watermark into the receiving project before importing the preset. The [batch delivery example](../examples/batch-delivery.sh) creates a full-resolution master, JPEG delivery, cropped social image, archival TIFF and dual-watermark publishing copy from pinned revisions.

- Resize settings take pixels. `fit` uses width, height and/or long- and short-edge caps to preserve aspect ratio. `crop` centers an exact width and height. `pad` centers a fitted image on a transparent canvas in PNG and TIFF or a black canvas in JPEG. Lanczos3 is the default, with linear and nearest filters available. Set `allow_upscale` explicitly to enlarge image content. Choose output dimensions in the target ratio, such as 1080 × 1350 for 4:5.
- Choose `png_compression` from `uncompressed`, `fast`, `default` and `best`, or `tiff_compression` from `uncompressed`, `lzw` and `deflate`. `sharpening` applies a final pixel-level detail adjustment from 0 through 2, before applying any watermarks. Sharpening protects strong edges on the final output grid after resizing.
- sRGB, Display P3, Adobe RGB, ProPhoto RGB and compatible custom ICC profiles are embedded. Conversion uses relative colorimetric interpretation, rounds to the nearest code value at the requested sample depth. Set `"gamut_mapping":"compress"` in export options or use `--gamut-compression` to compress high chroma at constant OKLab hue and lightness for the four built-in profiles. Custom ICC profiles use the existing color conversion and channel clipping. Delivery defaults preserve historical exports. Set `jpeg_subsampling` explicitly to `4:4:4`, `4:2:2` or `4:2:0` to choose how much color detail JPEG retains.
- Metadata defaults to `strip`. Select `camera`, `copyright` or `custom` with `fields` and/or exact `tags`. GPS requires explicit selection. `jobs verify JOB` checks the published file against its saved checksum. The artifact also reports verified dimensions, bit depth, ICC and preserved metadata fields.
- Use `watermarks import LOGO.svg` or `watermarks import LOGO.png` and pass the returned asset hash for each instance. For SVG, use self-contained vector graphics with lettering converted to paths. Review placement per photo on the delivered image. Specify width in pixels or as a fraction of output width. Pick an anchor and edge margins, an absolute pixel position or a relative position. Relative 0 and 1 move the rotated watermark’s bounding box to the opposite edges of its available travel. Control opacity, linear brightness, optional sRGB tint and clockwise rotation independently for each instance.

## Move a project

Run `project package DESTINATION` with `--project SOURCE.orp`. Use a new directory outside the project. Run `project validate-package DESTINATION` to check the manifest and all saved dependencies. Restore with `--project NEW.orp project restore DESTINATION`. The receiving directory must be new. A package uses relative paths, copies referenced originals as verified local originals, and includes all retained revisions, reference photos, generated RAW baselines, masks, semantic evidence, external preparations and patches, and saved presets with their required watermarks. Use `schema package-manifest` for file sizes and BLAKE3 hashes.

Packages omit render and batch queues, request receipts, local runtime installations and disposable render caches. Historical edits and accepted patches can be rendered with the materialized inputs. New RAW development needs the matching RawTherapee backend, opening HEIC sources needs libheif, and new semantic analysis needs a configured vision worker and model bundle. Use `doctor --json` to check the configured RAW executable path, libheif version and memory and cache settings. Use `vision models` to check model and worker requirements. The portable directory workflow accepts regular files and disallows traversal, symbolic-link entries and overwriting an existing destination.

Use `project package DESTINATION --current-revision-only` when transferring the active edits. The restored history shows the original baseline and current revision for each photo, or one entry for an untouched photo. Undo returns to the original baseline. Current masks, verified bindings, current external preparations and saved presets remain available. The package keeps older snapshots privately when an active edit or a saved dependency needs their exact pixels, such as a pinned external patch or a clone donor. The manifest reports the number of these supporting snapshots. Source history is unchanged.

To verify a handoff, export the same approved revision with the same settings on both sides. Run `jobs verify` with the new job ID after restoration. Compare the two files directly when using the same OpenRetouch version and export settings.

```sh
openretouch --project SOURCE.orp export PHOTO --revision REV --preset PRESET -o approved.tiff
openretouch --project SOURCE.orp project package portable --current-revision-only
openretouch project validate-package portable
openretouch --project RESTORED.orp project restore portable
job=$(openretouch --json --project RESTORED.orp export PHOTO --revision REV --preset PRESET -o restored.tiff |
  jq -er '.result.data.id')
openretouch --project RESTORED.orp jobs verify "$job"
cmp approved.tiff restored.tiff
```

Use an active revision UUID, a stored TIFF preset UUID and `jq` for this example. The destination directories and export paths must be new.

### Project storage and cleanup

```sh
openretouch --project session.orp project size --json
openretouch --project session.orp project clean --dry-run --json
openretouch --project session.orp project clean --apply PLAN_ID --json
```

Size and dry-run report per-category file counts, logical bytes, allocated blocks, retention and eligible bytes. Use `--details` for project-relative paths and reasons. File counts include aliases, but byte totals count each inode once. Filesystem block reporting can include shared copy-on-write extents. External sources are counted separately from the project footprint. A conflict lists the reason and suppresses the plan ID. Schema names are `project-storage`, `cleanup-plan` and `cleanup-result`.

The default plan selects `render_cache`, `review_cache`, `inspection` and `temporary`. Use `--category` to pick a subset or explicitly opt into `orphans`, which includes verifiable unreferenced semantic and RAW assets. Repeat `--preserve` with project-relative paths or `--preserve-category` to exempt files. Pass the same selection and preservation options to dry-run and apply. The plan ID expires when the project database or a selected file changes. Apply reports reclaimed bytes, skipped items and project integrity. Cleanup protects all retained revisions, copied and referenced originals, RAW materializations, masks, retained alternatives, export settings and assets, and unknown files. A running project operation can block cleanup.

`review inspect` and `review trial` use temporary evidence by default. `review batch --temporary-artifacts` saves a disposable selection of findings and can include a contact sheet. External patch comparisons and alignment evidence are also disposable. Regenerate evidence by repeating the same review or external command with its pinned inputs. Supply `--artifacts-dir` for review evidence you intend to retain, or use an explicit output file for native crops, mask overlays, comparisons and export. Copy any automatic evidence you intend to keep to a destination outside the project's automatic evidence directory. Earlier review files with ambiguous ownership are preserved.

The render cache defaults to 512 MiB (`OPENRETOUCH_CACHE_MIB`) and the review cache to 64 MiB (`OPENRETOUCH_REVIEW_CACHE_MIB`). New cache entries evict older unused entries as needed, and successful reads refresh the entry's recency. Set `OPENRETOUCH_CACHE_MIB=0` to bypass both caches or `OPENRETOUCH_REVIEW_CACHE_MIB=0` to bypass review cache only. Use cleanup to reclaim existing entries. Automatic evidence defaults to 256 MiB (`OPENRETOUCH_INSPECTION_MIB`). At its limit, reclaim temporary evidence or supply a retained output directory where supported. `OPENRETOUCH_STAGE_MIB` caps individual encoded staging outputs. Check the effective settings with `doctor --json`.

### Migrate saved operations

Run `project migrate-operations` on the historical project to preview changes. Preserve a project copy for exact historical rendering with its original OpenRetouch release. To commit the conversion, run `project migrate-operations --accept-rendering-changes`. The command updates SQLite in one transaction and preserves original images, mask pixels, and external inputs. A report with incompatible records leaves the database unchanged.

The report identifies operations and export settings whose rendering may change. Migration updates stage references for equivalent rendering. References to changed input stay stale so you can review and re-anchor a repair or refresh a semantic mask. Recheck patches and masks after a historical liquify edit changes the grid. Keep jobs and exported files as evidence of the original processing. For historical portable packages, restore with the corresponding release and then migrate the restored project. Update standalone JSON recipes to the current schemas before importing them.

## Develop camera RAW

Set `OPENRETOUCH_RAWTHERAPEE` to the executable inside the [RawTherapee 5.13 release](https://www.rawtherapee.com/downloads/5.13/) if it is outside the standard macOS application path. The RAW import route accepts CR2, CR3, NEF, ARW, RAF, DNG, RW2, ORF and SR2. The end-to-end fixtures cover all nine extensions. The tested camera and compression combinations are listed in the [RAW qualification matrix](ARCHITECTURE.md#raw-qualification-and-lens-validation). Other camera and compression combinations depend on the backend and may return `unsupported`.

Import creates an as-shot developed baseline. `raw develop PHOTO --settings FILE` sets the complete recipe in a new revision. Omitted keys take the defaults in `schema raw-settings`. For example, put `{"exposure_ev":0.35,"highlight_recovery":true,"white_balance":{"mode":"custom","kelvin":5750,"green":1.0}}` in the settings file. Use `op list PHOTO --details` or `history show` to read the settings back. `--revision original` selects the import baseline. Draft inspection and other edits can use the saved development with the backend disconnected.

Other settings select quality or fast demosaicing, the camera matrix or bundled profile, black offsets in sensor units, RAW chromatic-aberration correction, manual `lens_vignetting`, false-color passes and hot-pixel correction. For manual lens falloff, choose `amount` −100 to +100, `radius` 0–100 (default 50) and `strength` 1–100 (default 1), in RawTherapee slider units. Use the calibrated lens operation after development for geometric distortion correction. A selected RAW recipe keeps its PP3, backend version and digest, content dependency key, output ICC identity and the developed-file hash. The intermediate is a display-referred 32-bit floating-point TIFF.

HEIC requires a compatible libheif runtime with HEVC decoding. The tested version is 1.23.1. Set `OPENRETOUCH_LIBHEIF` to an absolute library path if needed. OpenRetouch reads the primary still, honors container rotation and mirroring, keeps supported alpha and bit depth, and interprets embedded ICC or supported NCLX signaling. The CLI reports PQ, HLG, gain maps, sequences and unsupported auxiliary images as unsupported.

## Correct calibrated lens distortion

Run `op lens-profile PHOTO --expect-revision REV --request-id KEY` on the full upright image before composition. The command selects a matching Lensfun camera, lens and calibration at the recorded focal length. With a RawTherapee app bundle it uses the bundled Lensfun 0.3.4 library and database by default. With a separate install, use `OPENRETOUCH_LENSFUN` for the 0.3.4 library and `--database PATH` or `OPENRETOUCH_LENSFUN_DB` for an XML file or directory.

Review camera, lens and focal metadata with `photos show`. When EXIF uses an alias or omits a field, pass `--camera-make`, `--camera-model`, `--lens-model` or `--focal-mm` explicitly. This example selects the Nikon Z 6 calibration at 52 mm.

```sh
openretouch --project session.orp op lens-profile PHOTO \
  --camera-make Nikon --camera-model 'Z 6' \
  --lens-model 'NIKKOR Z 24-70mm f/4 S' --focal-mm 52
```

The operation saves the matched calibration, focal length, crop factors and database digest in the revision. Existing revisions render without the Lensfun library or database. You can change `--strength` or bypass the operation with `op update`. Use `op lens-profile PHOTO --replace OPERATION_UUID` to select another calibration while retaining the operation ID. `inspect operation PHOTO OPERATION_UUID` compares against the same edit with the lens correction bypassed.

This path supports centered rectilinear Lensfun `poly3`, `poly5` and `ptlens` distortion. Unknown or ambiguous matches, focal lengths outside the calibrated range, shifted optical centers and unsupported models return a structured error. One active lens profile runs on the original grid and keeps that grid's dimensions. Expect transparent edges where the mapping extends beyond the input. Use a geometry aspect crop afterward if needed. The artifact stores the nonlinear map for forward and inverse `coords map` queries. [Lensfun 0.3.4 API](https://github.com/lensfun/lensfun/blob/v0.3.4/include/lensfun/lensfun.h.in)

## Apply ordered edits in one request

Use `capabilities` for the category index, `capabilities --category adjustments` for operator names and related commands, and `schema photographic --variant white_balance` for one typed input with its defaults and ranges. Use `capabilities --category dependencies` to check what this machine needs. Use `--details` on `capabilities` for the complete feature index.

`op apply FILE` accepts the `compound-request` schema. Use `-` as the file to read JSON from stdin. Each target requires its short ID or UUID and the current revision from `import`, `photos show` or the last edit receipt. This example shares an exposure adjustment and adds a local correction to one photograph. Replace the placeholder IDs and author a selection for the actual photo.

```json
{
  "steps": [
    {"type":"edit","edit":{"action":"add","adjustment":{"type":"exposure","ev":0.15}}}
  ],
  "targets": [
    {
      "photo":"PHOTO",
      "expect_revision":"REVISION_UUID",
      "steps":[
        {"type":"selection","name":"cheek","definition":{"type":"ellipse",
          "rect":{"x":560,"y":390,"width":170,"height":125}}},
        {"type":"edit","name":"local-tone","masks":{"target":{"result":"cheek"}},
          "edit":{"action":"add","adjustment":{"type":"photographic",
            "parameters":{"operator":"tone","highlights":-0.12}}}},
        {"type":"edit","edit":{"action":"update","id":{"result":"local-tone"},"strength":0.7}}
      ]
    }
  ]
}
```

- Shared steps run before photo-specific steps. Selection steps evaluate on the guarded revision, at stage zero unless a stage is specified. They return the resolved mask and recipe IDs. Use ordinary typed selections such as polygons, imported masks and explicitly identified subject or scene regions.
- Use a mask UUID, `{"result":"earlier-selection"}`, `{"name":"client skin"}`, or `{"role":"client","region":"facial_skin"}` for each step target, exclusion or protection. Set `save_as` on a compound selection or `name` on a `masks resolve` request to save a unique, case-sensitive name on the photo. Find named selections in `masks list PHOTO`. A name resolves to the latest selection version at the time of the new request. Use a mask UUID to pin an older version. Role references require an explicit subject binding and a verified region mask on that photo. The receipt gives the resolved subject and mask IDs. Use an operation UUID or an earlier edit name for update, move and remove. Names are scoped to one request and one photo.
- When the step carries `masks`, use a new or replacement `photographic` or `retouch` adjustment without inline masks. The operation is stored in the same format accepted by other commands. For nested reference swatches, donor masks and other specialized controls, use their saved UUIDs in the original typed definition.
- All revision guards must pass before any step runs. In the default `atomic` mode, an invalid step or final graph rolls back the entire request. In `partial` mode, failed steps roll back individually, steps referencing missing results fail explicitly, and valid independent steps continue. Each edited photo gets one new accepted revision. Check `failed_steps` and the indexed step errors even on exit zero. Use a new request ID after changing the request or its guards.
- Each edit keeps its own ID and parameters. Run `op list PHOTO` for the operation summary, `op list PHOTO --operation OP` for one editable definition, and `op list PHOTO --details` for the full graph. Use `styles create --operations` to group appropriate edits from the receipt or `styles apply` to reuse a saved style on explicitly selected photos.

## Correct tone, color, detail and composition

Pass a JSON file to `op add PHOTO --parameters FILE`. Existing operations accept the same JSON with `op update PHOTO OP --parameters FILE`. Discover exact properties and defaults with `schema adjustment`. For a tone edit use `{"type":"photographic","parameters":{"operator":"tone","highlights":-0.2,"shadows":0.15,"highlight_compression":0.5}}`.

| Operator | Parameters and neutral values |
| --- | --- |
| `exposure` | `ev` from −10 to +10 stops, 0 is neutral. For a mask, use `{"type":"photographic","parameters":{"operator":"exposure","ev":0.5}}` with a top-level mask |
| `tone` | `brightness`, `contrast`, `highlights`, `shadows`, `whites`, `blacks` and `midtones` from −1 to +1. `highlight_compression` from 0 to 1. All default to 0 |
| `white_balance` | `kelvin` 2500–12000, default 6500. `tint` −1 to +1, default 0. This adjusts an already-developed image |
| `color` | `saturation`, `vibrance`, `lightness` from −1 to +1 and `hue_degrees` from −180 to +180. All default to 0. Optional `range` uses `center_degrees` 0–360 and `width_degrees` 1–180 |
| `channel_balance` | Three RGB gains in `ev`, each from −4 to +4 stops, default `[0,0,0]` |
| `grade` | `zone` is `shadows`, `midtones` or `highlights`. `hue_degrees` 0–360 and OKLab `chroma` 0–0.15. Defaults are midtones and zero chroma |
| `curve` | `channel` is `master` (default), `red`, `green` or `blue`. Supply 2–64 ordered `{input,output}` points in [0,1] with first input 0 and last input 1. An identity curve is neutral |
| `levels` | Same channels as curves. `black_point`, `white_point`, `output_black` and `output_white` in [0,1]. Default ranges are [0,1]. `gamma` 0.1–10, default 1 |
| `detail` | `kind` is `sharpening`, `luminance_noise_reduction`, `chroma_noise_reduction`, `clarity` or `texture`. `amount` 0–1, default 0. Filter `radius` 0.4–12 pixels, default 1. `threshold` 0.001–1 linear luminance, default 0.03 |
| `match` | `tone_ev` −4 to +4 and two `chroma_delta` offsets −0.25 to +0.25 each. Defaults are 0. The offsets use exposure-normalized OKLab chromaticity. Usually generated by `samples match` |

Use one operation for each setting you want to compare, reorder or bypass independently. Each photographic operation can include a top-level `mask` with a source-oriented rectangle, polygon, or a row-major raster of values from 0 to 1. A raster mask covers the original upright photo and can contain up to 1,048,576 samples. Operators run in graph order and detail radii use the incoming pixel grid. See [operator math](ARCHITECTURE.md#color-and-rendering).

Tone preserves the ordering of adjacent luminances even with opposing controls. Its optional shoulder compresses bright developed tones. Use RAW development for highlight information present in sensor data. A clipped source channel contains no usable detail at its clipped pixels. Curves use smooth interpolation through the supplied points and carry values outside the nominal range through the endpoint. Exposure remains an exact gain in stops.

Color applies hue rotation at the effective mask and operation strength, attenuates positive saturation for already chromatic colors and protects near-neutral colors from vibrance. White balance uses display-relative temperature and tint with Bradford adaptation. Grade each tonal zone independently. Detail uses independent edge-aware luminance and chroma controls. Choose the radius in incoming photo pixels and adjust the threshold against a native crop. Use `sharpening` for capture detail, `texture` or `clarity` for creative detail and export sharpening for the final delivery dimensions.

Reuse the same native rectangle when comparing alternative strengths. The renderer can reuse valid upstream regions from the project render cache.

Run `inspect quality PHOTO --roi X,Y,W,H --before original --profile display-p3` for native histograms, clipping, gamut counts, hue and chroma change, local contrast and detail residuals. Use `--operation UUID` to compare against that operation bypassed. A flat-region residual is a noise estimate and can include fine texture. Increased local overshoot is a halo indicator. The command measures the working render before delivery gamut mapping. Use `inspect compare PHOTO --roi X,Y,W,H` or `inspect operation PHOTO OP --roi X,Y,W,H` for aligned 16-bit side-by-side crops. Use `op list PHOTO --revision REV --operation OP` and `styles show` for parameters and strengths. `review batch` can flag sharpening overshoot and detail loss using local evidence.

For composition use `{"type":"geometry","parameters":{"rotate_degrees":2.4,"aspect":"4:5"}}`. Clockwise rotation accepts −180 to +180 degrees. Set `flip_horizontal` or `flip_vertical` as needed. For taper use `horizontal_perspective` and `vertical_perspective` between −0.8 and +0.8, or supply `rectify_quad` with the four normalized input points in top-left, top-right, bottom-right, bottom-left order. Aspect choices are `original`, `1:1`, `4:5`, `3:2`, `4:3`, `9:16` and `16:9`. The aspect crop is centered. `canvas` is `keep` by default or `expand`. `resample` is `bilinear` by default or `nearest`. Geometry strength is 0 or 1. Use a source-aligned `op crop` on an unwarped grid. Use a geometry aspect crop after lens or perspective correction.

## Match a reference and synchronize edits

1. Copy a comparison image into the project with `references import FILE`. Save a measurement with `samples save NAME --input SOURCE.json --region REGION.json`. For a reference, the source JSON is `{"type":"reference","id":"REFERENCE_UUID"}`. For an edited photo use `{"type":"photo","photo":"PHOTO_ID"}` and optionally specify a revision in the JSON.
2. Use `schema sample-region` to select a native pixel, rectangle, polygon mask or raster mask. Omitting the region measures the full revision. `--space` accepts `linear-rec2020`, `srgb` or `oklab`. The result includes distributions, a 256-bin luminance histogram and sRGB clipping counts. `samples show SAMPLE_UUID` reads a saved measurement, including after the reference is removed.
3. Run `samples match PHOTO --settings MATCH.json` with `{"reference":"SAMPLE_UUID","tone":0.25,"chroma":0.3}`. The region selects the subject measurement. Set optional `contrast` strength (0–1), and `range` and `zone` for the chromatic correction. Tone aligns median luminance, contrast uses the robust percentile span, and chroma uses exposure-normalized swatches. Save the reference in OKLab for component medians. Choose comparable lighting and subject regions. The match saves its effective parameters and sample provenance. For spatially limited application, copy the resulting parameters into a photographic or localized adjustment with the intended mask.
4. Capture useful global adjustments with `presets create NAME PHOTO`, optionally selecting comma-separated operation IDs via `--operations OP1,OP2`. `presets export UUID -o NEW.json` writes the portable JSON. To update an existing preset, keep its ID and reusable slot IDs, increase `edition` by one, then use `presets import FILE --expect-edition PREVIOUS`. A slot keeps its category across editions, even when an edition omits it. Assign a new slot ID when changing category.
5. Apply with `presets apply UUID PHOTO_A,PHOTO_B`. Use `--targets FILE` for per-photo expected revisions. Reapplying the same edition preserves operation IDs and local overrides. Use `--sync FILE` with `{"categories":["tone","color"],"reset_overrides":true}` to reset local settings in selected categories. The apply commits all target revisions together.

[The mixed-format example script](../examples/base-correction.sh) executes a complete project workflow with a RAW, a display image and a reference. [The CLI schema](#agent-protocol) covers the standalone preset, sample and matching JSON files.

## Select and protect a local area

Selection recipes use upright source pixel coordinates. The center of the first pixel is `(0.5, 0.5)`. A recipe can produce a new immutable mask or amend an existing recipe. Each resolved asset has a separate ID. Saved edits refer to the exact mask used. To restore earlier coverage, attach the earlier mask ID or navigate to an earlier edit revision.

Read `schema resolve-selection`, `schema selection-definition`, and `schema local-mask` for fields and legal ranges. Create a rectangle by saving this as `target.json`.

```json
{"definition":{"type":"rectangle","rect":{"x":200,"y":300,"width":600,"height":450}}}
```

```sh
openretouch --json --project session.orp masks resolve PHOTO target.json --request-id target-1
openretouch --json --project session.orp masks show MASK_UUID
openretouch --json --project session.orp masks overlay MASK_UUID --roi 200,300,512,400 -o selection.png
openretouch --json --project session.orp masks export MASK_UUID --roi 200,300,512,400 -o coverage.png
```

Save the ID at `result.data.mask.id`. Pass `expect_revision` and a distinct request ID for each mutation. A recipe amendment uses `"amend":{"id":"RECIPE_UUID","version":1}`, where `version` is the current recipe version. Keep the saved recipe and mask IDs for reopening and review.

| Recipe type | What it selects |
| --- | --- |
| `rectangle`, `ellipse` | A rectangle in source pixels using `rect` |
| `polygon`, `bezier` | A closed freeform outline from points or cubic segments |
| `brush` | A stroke with radius, hardness, opacity, flow, spacing and per-point pressure. Set `erase:true` and provide an existing `base` mask to erase. Use a single-edge or multi-point path |
| `import` | Raw grayscale coverage or the alpha channel of a JPEG/PNG/TIFF supported by the image decoder, with exactly the upright source dimensions. Use `channel:"gray"` or `"alpha"` |
| `patch` | Replace the coverage of an existing `input` inside an integer source-pixel `roi`. Supply the local file as `path` with `channel:"gray"` or `"alpha"`. Its dimensions must match the crop exactly |
| `combine`, `refine` | Saved mask IDs and an algebra or refinement operation. Use `dilate`, `erode` or `feather` independently. Use `boundary`, `guided` or `edge_aware` to fit coverage to image evidence |
| `color`, `flood` | Linear Rec.2020 luminance, OKLab hue or chroma, sampled color distance, or a connected region starting at a pixel |
| `subject_region`, `scene_region` | A saved subject region or analysis background/foreground. Pass `accept_proposal:true` to resolve a model proposal for review |

Color, flood and guided selections read the full source grid at `stage`. Stage zero is the developed source. Stage one includes the first operation. Choose a stage before cropping or warping. Point, rectangular mean, and explicit value samples support OKLab, clipped encoded sRGB and linear Rec.2020. Use inclusive ranges and a transition width to select highlights, midtones, shadows, or neighboring colors. Combine a color mask with an anatomical mask using `intersection` to constrain its reach.

### Refine and repair a mask boundary

Use `masks boundary MASK --roi X,Y,W,H` to get a source-coordinate bounding box, per-tile counts, and the crop mapping. A transition pixel has coverage between 0.10 and 0.90. An edge pixel has a neighbor to the right or below on the other side of 50% coverage. These measures flag areas to inspect. The mask's review status and `subjects show` describe model uncertainty and visibility. Use `masks overlay MASK --boundary --roi X,Y,W,H -o boundary.png` to see the same areas at native size.

Save a refinement request and pass it to `masks resolve PHOTO FILE`. Choose `skin` for broad face or body skin edges, `clothing` for garment edges, `hair` for hairlines, `detail` for small features such as lips, and `silhouette` for a whole person. Each profile has a default radius. Set `radius` to 1–64 source pixels to change the search neighborhood. Omit `roi` to inspect and refine the whole grid. The memory estimate includes the mask buffers, guide raster and working tile. If the estimate exceeds the budget, narrow `roi` around the boundary. This reduces guide and tile memory. The mask buffers still cover the full source grid.

```json
{
  "definition": {
    "type":"refine",
    "input":"MASK_UUID",
    "refinement":{
      "type":"boundary",
      "profile":"skin",
      "roi":{"x":200,"y":300,"width":512,"height":400},
      "preserve":"OPTIONAL_PRESERVATION_MASK_UUID"
    }
  }
}
```

Omit `preserve` if there is no additional mask to lock at 50% coverage. Refinement automatically retains pixels from a brush applied over a base, a saved patch, a verified anatomical binding, or a correction explicitly marked in the mask algebra. A verified region locks its full grid when refined on its own. In a combination it locks only its nonzero coverage. To mark a path correction, add its input ID to a `preserve` array in the `combine` recipe. This retains the combined value wherever that path has coverage. Set `replace_manual:true` on the outer `refine` object to release inherited locks for that pass. Later refinement passes preserve the updated values in those regions by default. Earlier mask IDs remain available. Use the image stage that produced the proposal or the stage where you drew the correction.

For external correction, export the region with `masks export MASK --roi 200,300,512,400 -o coverage.png` and open its 16-bit grayscale image in any mask editing tool. Keep the crop size and upright orientation. Use the origin and size in the export's source mapping to reintegrate the corrected file.

```json
{
  "definition":{
    "type":"patch",
    "input":"MASK_UUID",
    "path":"corrected.png",
    "channel":"gray",
    "roi":{"x":200,"y":300,"width":512,"height":400}
  }
}
```

The new mask copies the input coverage outside the crop. Review it as an overlay and with a real localized edit before binding or using it as hard protection.

An adjustment can use any photographic operator with a mask. Save this example as `local.json` and substitute the IDs.

```json
{
  "type":"localized",
  "parameters":{"operator":"white_balance","kelvin":5700},
  "masks":{
    "target":"TARGET_UUID",
    "exclusions":["EXCLUDE_UUID"],
    "protections":[{"mask":"LIPS_UUID","mode":"hard","strength":1}]
  }
}
```

Run `op add PHOTO --parameters local.json --expect-revision REV --request-id local-1`. Run `masks effective PHOTO OP --roi X,Y,W,H --transparent -o effective.png` to check the final weights. Run `inspect operation PHOTO OP` to compare the resulting edit. Exclusions subtract their maximum coverage. Hard protection owns pixels where its sampled weight is at least 0.5 and leaves those pixels untouched by the operation. Soft protection reduces coverage according to its mask and strength. Overlapping protection rules use the strongest blocking value.

Use `masks show MASK --revision REV` to inspect inherited dependencies. If an edit reports `stale_mask`, resolve the recipe again at the updated source stage or explicitly reuse its saved coverage with `use_frozen:true`. A mask that needs review must be accepted explicitly with `accept_review:true`, or use a user-verified region binding. Local operations map source masks through supported crop, projective and lens transforms at render time. `masks contact MASK_A,MASK_B -o sheet.png` produces a mapped comparison across photos. The exact mask export uses 16-bit linear grayscale in PNG. Overlay jobs also return provenance, panel mappings and checksums.

[Executable selection and protection example](../examples/selection-workflow.sh)

## Analyze subjects on Apple Silicon

The main CLI runs without the vision runtime. Set up vision explicitly for each project. The worker uses native LiteRT and MediaPipe Tasks for semantics and landmarks, and ONNX Runtime for point- and box-prompted SAM 2. Models and runtimes are checked against pinned SHA-256 files. The CLI never downloads or changes them during an analysis. Use `vision models` for model licenses, versions, labels, limits and provider details.

```sh
spikes/vision/fetch-models.sh target/r3-models
uv --no-managed-python venv --python 3.12 target/r3-vision-venv
uv pip install --python target/r3-vision-venv/bin/python \
  'mediapipe==0.10.35' 'onnxruntime==1.24.4'
LITERT_LIB_DIR="$PWD/target/r3-models/litert" LITERT_NO_DOWNLOAD=1 \
  CARGO_TARGET_DIR="$PWD/target/r3-vision-build" \
  cargo build --release --locked --manifest-path crates/vision/Cargo.toml
```

The wheels supply the two native libraries. OpenRetouch launches a Rust binary for inference. Use `schema vision-config` to create a JSON object with `worker`, `models`, `litert`, `onnx`, `mediapipe` and `provider:"cpu"`. The first two paths point to the compiled `openretouch-vision` worker and `target/r3-models/models`. The last three file paths identify `libLiteRt.dylib`, `libonnxruntime.1.24.4.dylib`, and `libmediapipe.dylib`. The two wheel libraries are under the environment’s `site-packages/onnxruntime/capi` and `site-packages/mediapipe/tasks/c` directories. Run `vision install config.json` and save the returned installation UUID.

1. Run `vision analyze PHOTO INPUT.json` with `{"installation":"INSTALLATION_UUID"}`. To correct a missed or overlapping instance, supply one prompt object per candidate in `prompts`. A prompt has a source-pixel `bounds` rectangle and/or `positive` points, plus optional `negative` points. The analysis keeps the old subject IDs available. An analysis request can include `timeout_seconds` and a caller-supplied `cancel_id` for `vision cancel ID`.
2. Inspect `vision overlay ANALYSIS --max-edge 1200 -o subjects.png`. Add `--semantic` for class colors or use `--roi X,Y,W,H` in place of the preview edge for native evidence. Read the label legend from the artifact. Use `subjects show PHOTO SUBJECT` for pose and face landmarks, overlap, detection provenance, and region states.
3. Use `subjects bind-role PHOTO FILE` with `{"subject":"SUBJECT_UUID","name":"client"}`. Bind each photo independently. Use `subjects correct-laterality PHOTO FILE` with `{"subject":"SUBJECT_UUID","laterality":"model"}` after checking the anatomical side, or `"swap"` if reversed. `"unknown"` removes the confirmation. Keep sides unknown when the pose is ambiguous.
4. Resolve the chosen region and inspect its native boundary. Use the [boundary workflow](#refine-and-repair-a-mask-boundary) to refine, paint, erase or patch the mask where needed. Use `subjects bind-region PHOTO FILE` with `{"subject":"SUBJECT_UUID","region":"neck","mask":"VERIFIED_MASK_UUID"}` to confirm the corrected region. Use `mask:null` to remove that binding. Hair strands, accessories, makeup, eyelashes and natural marks need manual review or protection. A model region with insufficient visibility evidence returns an explicit state.
5. For role-based sync, add `"semantic":{"target":{"role":"client","region":"neck"}}` to a portable preset item containing a normal global adjustment. A binding can include exclusions or hard/soft protections by role and region. By default synchronization requires verified masks. Set `accept_proposals:true` only when the workflow explicitly allows model proposals. Import the preset, then run `presets synchronize PRESET_UUID SYNC.json` with `{"missing":"skip","targets":[{"photo":"PHOTO_A"},{"photo":"PHOTO_B"}]}`. `"reject"` rolls back the photo revisions on a missing region. `"skip"` reports the slot and leaves it inactive. Both policies preserve per-photo overrides unless `sync.reset_overrides` is enabled.

Use `schema analyze-photo`, `bind-role`, `bind-region`, `correct-subject`, and `semantic-preset-sync` for the JSON contracts. The recorded mask and source stage are sufficient to reopen and render an accepted edit without inference. [Vision measurements and scope](ARCHITECTURE.md#local-vision)

## Retouch portraits

Use `schema adjustment` for the complete operation object, `schema retouch` for the tools and `retouch --help` for inspection and blemish commands. A retouch operation uses `{"type":"retouch","parameters":...}`. Add it with `op add PHOTO --parameters FILE --expect-revision REV --request-id KEY`. Update the same operation ID with `op update PHOTO OP --parameters FILE`, or change its strength or enabled state without replacing the recipe. Keep the UUID of an edited stroke and remove it from the list to delete it. Use a shared optional `group` UUID to associate operations. Undo and redo select complete photo revisions.

Retouching runs on the oriented source grid before lens correction, crop and projective transforms. Coordinates are pixel edges with centers at `(x + 0.5, y + 0.5)`. A stroke has a UUID, `path` points with optional `pressure`, and a `brush` with `radius`, optional `hardness`, `opacity`, `flow` and `spacing`. Radius is in source pixels. Spacing is a fraction of radius. Pressure, hardness, opacity, flow and stroke/operation strengths use 0–1. A stroke can be disabled with `enabled:false`.

Resolve a subject and the intended skin region, then review its mask. Supply `masks` using the local mask schema. Add explicit hard protections for makeup, eyes, eyebrows, lips, natural marks, jewelry, clothing and neighboring subjects as needed. Tools with paths may use the brush alone. Skin, frequency and automatic donor tools require a mask. Save a fresh region or explicitly use frozen coverage when dependencies change. Version 1 and 2 repairs and liquify record their original input stage and, when that input changes, fail with `stale_retouch`. See [Recover stale retouch dependencies](#recover-stale-retouch-dependencies) to review and re-anchor downstream edits.

| Tool | Parameters and review |
| --- | --- |
| `clone` | `source` is `{"type":"input"}`, `{"type":"original"}`, a `revision` with `photo_id` and `revision_id`, or a saved `reference` with `id`. Each item in `strokes` contains a `stroke` and `donor`. A point donor accepts `point:{x,y}`, optional `aligned` (true), `rotation_degrees` (0) and `scale` (1). Aligned sampling offsets from the first path point, while non-aligned dabs each anchor to the same donor point. Every stroke reads the frozen operation input or the pinned external source. |
| `heal` | Uses the clone stroke format. It matches donor color to the visible destination boundary and transfers local detail. Use a carefully chosen point and a narrow path for hair strands. `{"type":"auto","search_radius":40}` is available for small spots using the input and a verified mask. It checks candidate footprints against the same coverage and protection as the destination. Review the donor overlay and ranked candidates. |
| `inpaint` | Supply `strokes` with radii of 0.5–8 pixels. This reconstructs a small smooth area using the visible pixels around the path. Transparency, strong boundaries and non-convergence require review. Use checked donor healing for detailed texture. |
| `dodge`, `burn` | Use a positive `ev` up to 4, `strokes` or a mask, and an optional soft `luminance:[low,high]` gate in linear Rec.2020 luminance. Use an empty stroke array for mask-only work. Positive EV rolls off in highlights. |
| `frequency` | Adaptive tone and texture control with independent radii, residual, recovery and low-band settings. Use `fixed_frequency` for a prescribed split and signed detail gain |
| `skin` | Supply `correction` with `type` such as `harmonize`, `chroma_match`, `redness_reduce`, `brighten` or `saturation`. For chroma matching, use a local `region` reference mask, a `named_sample` (from any supported photo or reference asset), or explicit `oklab` statistics. This control limits the chroma shift and holds linear luminance. Give each independently lit skin region its own mask and strength. |
| `liquify` | Ordered `strokes` contain a `mode` and `stroke`. Push uses a path or a single point with an explicit forward `vector`. Pinch and bulge can use points or paths. Restore and smooth edit the preceding field within this operation. Set `max_displacement` in source pixels and review the field. Version 2 also accepts `constraints.anchors` and `constraints.lines` to pin points and line segments. |

Version 2 clone uses bounded bicubic interpolation on opaque subpixel samples. Heal uses aligned donor gradients and a screened correction from intact destination boundary samples. Non-aligned heal fits a local color and lighting correction for each dab. Version 2 inpaint uses harmonic reconstruction in smooth areas and can continue an observed edge or line when visible samples agree on both sides of a narrow repair.

Give a clone or heal `parameters.donor_masks` to specify a separate verified selection, exclusions and protection on the donor photo and stage. Destination `masks` govern which pixels can change. Automatic healing without `donor_masks` uses the destination selection for donors too. It searches one-point spots up to a 48 px radius. Use a donor selection limited to matching skin, hair, clothing or background, and protect marks and features in both selections as needed. Manual donors use the same point coordinates and transforms, and respect any explicit donor selection.

For a revision-backed clone or heal, choose a donor revision on the native grid. Active clone and heal edits in that revision must draw from their own input. Its texture recovery can use detail from the same operation. If the donor uses an original, reference, or saved revision for a repair, or uses pinned recovery, export the desired donor revision at native resolution. Import the export with `references import FILE` and use the returned reference UUID as the donor.

To detect blemishes, give `retouch detect PHOTO FILE` a verified `masks` object, `max_radius` (2–32 px), `threshold` (0.003–0.2 Oklab local contrast), `limit` (1–200) and optional native `roi`. Read the proposed coordinates and UUIDs via `retouch candidates SET`. Use `retouch candidate-overlay SET --roi X,Y,W,H -o candidates.png` to inspect them on the exact detector input. Amber, green and red indicate unreviewed, accepted and rejected respectively. The detector ranks compact local anomalies, suppresses thin ridges, and reports contrast, compactness and possible natural features. Heuristics cannot identify every freckle, mole, pore, hair, makeup detail or reflection. Keep these candidates unreviewed or reject them unless the edit calls for their removal. After checking the source crop, record decisions with `retouch review SET FILE`, where the file contains an array of `{"candidate":"UUID","status":"accepted"}` or rejected entries and an optional group UUID. Optionally supply `point:{"x":...,"y":...}` and `radius` to revise an individual candidate. Run `retouch repair SET FILE --expect-revision REV` with explicitly accepted candidate IDs. Each entry accepts `method` (`heal` by default, `clone` or `inpaint`). Set a point or automatic donor for heal, a point donor for clone, and omit the donor for inpaint. Each stroke retains its candidate UUID.

```sh
openretouch --json --project session.orp retouch report PHOTO OP --revision REV
openretouch --json --project session.orp retouch inspect PHOTO OP --revision REV --roi 830,520,640,480 -o retouch-pair.png
openretouch --json --project session.orp retouch inspect PHOTO OP --revision REV --view effect --roi 830,520,640,480 -o effect.png
```

`retouch report` includes ranked candidates with coordinates, measured match components, selection and rejection reasons, and per-stroke `repair_issues` with source bounds. Use `--view donors` on same-photo donors for their anchors and the destination overlay. `--view repair-boundary` maps the increase in local boundary gradient, while `--view repair-seams` highlights suspected seams in the result. The report includes interior gradient measurements and donor reuse. These are review signals. A skipped stroke or pixel leaves its input intact and appears in batch review. You can change its donor, edit its stroke or masks, or prepare a pinned external patch for the unresolved area.

For a manual push with a single point, place the brush at the desired destination and supply the forward `vector` from the source landmark to that destination. The report includes the requested and measured destination after the full composed field for each such control. Brush and operation strength scale authored motion, and the final geometry depends on all strokes and protections. A 20% strength control has no fixed relationship to contour width. Angle a path along the intended movement, or use separate single-point strokes with stable UUIDs. Keep nearby compatible strokes in one operation for a single image resample. The solver scales unsafe candidate regions independently and reports the applied scales, sample conflicts, principal stretch, and requested controls that missed their destinations. It rejects a region if it cannot construct a usable field.

For a qualified arm contour, use `schema upper-arm-reshape` and `retouch upper-arm PHOTO FILE --expect-revision REV`. Confirm the subject's anatomical side and verify the visible contour at native resolution. Supply the subject UUID, side, one to five confirmed contour points, inward distance in source pixels, brush radius, and a reviewed transition mask. Protect attachments, straps, jewelry, nearby people and background lines. Choose a different contour or stop when a landmark is occluded, when another subject overlaps the influence, or when the exposed background would need hidden detail. The command records standard editable push strokes, runs the same deformation checks as manual liquify, and reports actual contour movement and joint motion. Use `--view landmarks` to see authored contour points in red, measured positions in green, and joint anchors in blue.

### Remove a flyaway or refine a small part of the hairline

Work on the oriented source grid before crop, lens correction, projective geometry or Liquify. At native size, resolve a local search mask and choose an ROI around the strands you want to inspect. For the silhouette, use a verified hair mask from [boundary refinement](#refine-and-repair-a-mask-boundary) with the `hair` profile. Supply it as context and add separate hard protections for the hairline, nearby strands you intend to keep, skin features and clothing details. Set an exclusion or soft protection where the transition requires it. Keep each silhouette correction local.

```json
{
  "masks": {"target": "SEARCH_MASK_UUID"},
  "roi": {"x": 1385, "y": 1000, "width": 118, "height": 110},
  "hair": "HAIR_MASK_UUID",
  "face": "FACE_MASK_UUID",
  "clothing": "CLOTHING_MASK_UUID",
  "min_length": 12,
  "threshold": 0.015,
  "limit": 24
}
```

Save the settings above with the verified UUIDs. Run `retouch hair detect PHOTO detect.json --revision REV`, then `retouch hair candidates SET` and `retouch hair overlay SET --roi X,Y,W,H -o strands.png`. The search is limited to 4,194,304 pixels per request. `hair`, `face` and `clothing` are optional context masks. They distinguish crossings, silhouette extensions, hairline and hair texture heuristically. Background classification uses all three masks. Missing context can leave a strand unclassified. Each path has native pixel centers, estimated diameters, a bounding region, Oklab contrast, arc length and directional agreement. Unreviewed paths appear amber, accepted paths green, and rejected paths red. Both bright and dark thin structures can be proposed. Natural hairs, threads, edges and reflections can produce candidates, and low-contrast strands can be missed.

Run `retouch hair review SET decisions.json` with decisions such as the one below. Replace the path to adjust where it runs or to taper the width. Width is the diameter in native pixels.

```json
[
  {
    "candidate": "CANDIDATE_UUID", "status": "accepted",
    "path": [{"x": 1409.5, "y": 1040.5, "width": 1.4}, {"x": 1420.5, "y": 1043.5, "width": 2.1}]
  }
]
```

Run `retouch hair repair SET repairs.json --expect-revision REV` on the reviewed input. Pass only the accepted IDs you intend to repair. Each entry accepts a `method` of `inpaint`, `heal` or `clone`. Use a point donor for clone, a point or `{"type":"auto","search_radius":32}` for heal, and omit donors for inpaint. Supply a separate, matching `donor_masks` region for heal or clone when the donor coverage differs from the destination. Override `masks` to adjust the target, protections or exclusions per strand. Strength and softness independently range from 0 to 1. They default to 1 and 0.25. The command saves each repair as a strand-mode operation with its own editable strength and enabled state. An edit earlier in the revision can change the input to a later strand repair, so review both when they interact.

```json
[{"candidate":"CANDIDATE_UUID","method":"inpaint","strength":0.85,"softness":0.35}]
```

For a manual path use `op add` with `parameters.mode:"strand"` in a clone, heal or inpaint recipe. Give each brush point an optional `radius` in source pixels. Set the brush radius to the largest local radius, up to 8 px, and use point pressure to control strength independently. Candidate-based repairs add a one-pixel feathering allowance around the estimated half-width. Inpaint estimates the visible surface from compatible samples across the stroke. Use healing or cloning with a matching donor for directional texture. Automatic healing evaluates the translated path along several points before testing the full donor footprint. A repair with insufficient evidence reports `repair_issues` and leaves that stroke's input pixels intact.

Inspect `retouch report PHOTO OP` followed by native `retouch inspect` views `compare`, `effect`, `difference`, `donors`, `repair-boundary`, `repair-seams`, `hair-residual`, and `hair-direction`. Use the last two to locate surviving ridges and changes across local gradients. In `review batch`, `hair_residual`, `hair_direction_discontinuity`, and `healing_artifact` are visual findings. Confirmed hard-protection and outside-support changes have their own checks. If a local repair needs details absent from the current photograph, use the [external patch workflow](#integrate-an-external-image-edit) to export the pinned crop, context and masks, then compare and apply an independently prepared result.

Use `schema detect-flyaways`, `schema flyaway-decisions`, `schema flyaway-repairs`, `schema retouch` and `schema retouch-report` for the contracts.

### Refine skin texture

Use `tool:"frequency"` on a reviewed skin mask for adaptive texture refinement. Use `fixed_frequency` when you need a fixed split radius, direct low-band OKLab offsets or explicit high-band gain. Set `luminance_only:true` to smooth only the luminance of the low band. Use `schema retouch` and `schema retouch-report` for the JSON contracts.

```json
{
  "type": "retouch",
  "masks": {
    "target": "SKIN_MASK_UUID",
    "protections": [
      {"mask": "FEATURES_AND_MARKS_MASK_UUID", "mode": "hard", "strength": 1}
    ]
  },
  "parameters": {
    "tool": "frequency",
    "settings": {
      "smoothing": 0.35,
      "texture_preservation": 0.9,
      "micro_tone": 0.15,
      "max_correction_ev": 0.12,
      "edge_protection": 0.8,
      "transition": 4
    }
  }
}
```

| Setting | Effect |
| --- | --- |
| `op add --strength` or `op update --strength` | Multiplies the edit from 0 to 1. A style factor multiplies it again. |
| `separation_radius`, `smoothing_radius` | Optional native pixel settings for detail separation (1–64) and the broad tonal band (2–192). The broad radius must exceed the separation radius. Omit them to size the bands from the photo and target mask. The micro-tone radius is halfway between them, rounded up. If the radii differ by one pixel, micro tone and smoothing use the same radius. |
| `smoothing`, `micro_tone` | Independent 0–1 controls for broad smoothing and correction of smaller light and dark patches. Both default to 0. |
| `texture_preservation`, `texture_contrast` | Preservation (0–1, default 1) controls how much fine residual can be attenuated during smoothing. Contrast (0.5–1.5, default 1) changes the contrast of eligible detail. Small spikes and pronounced marks receive less boost. |
| `texture_recovery`, `recovery_source` | Recovery (0–1, default 0) restores part of the fine residual softened by the same operation. Supply `recovery_source` to recover eligible luminance detail from an earlier input while keeping the current color ratios and broad color grade. |
| `max_correction_ev`, `edge_protection`, `transition` | The local luminance cap is 0–0.5 stops (default 0.12). Edge protection (0–1, default 0.8) guards strong edges. Transition (0–32 native pixels, default 4) tapers the effect inward at mask holes and strong edges. |
| `low_oklab` | Optional explicit low-band color offset, up to ±0.25 per channel. Default is zero. Use the separate harmonization operation for skin color matching. |

Use refined masks, manual mask edits and hard protection for eyes, lashes, brows, makeup, lips, hair, natural marks, jewelry, clothing and other subjects. For adjacent areas that need different strengths, give the masks soft overlapping transitions or use one combined target where the same treatment applies. For a portable recipe, bind mask roles per photo and leave out the photo-specific recovery source. Presets scale explicitly authored radii and transition by the existing target-size convention. Omitted radii still use automatic sizing at render time. Use separate overrides for photo-specific treatment, including pinned recovery.

For pinned recovery, set `recovery_source` to `{"revision":"REV_UUID","operation":"OP_UUID"}`. Choose the saved revision containing the earlier retouch operation on this photo. OpenRetouch samples the stage immediately before that operation. It must share the current input’s native grid and deformation. If that stage already uses a historical clone or heal donor or pinned recovery, choose an earlier compatible operation.

Run `retouch report PHOTO OP --revision REV` for requested settings, effective strength, the three native radii, the transition width and the recovery input stage key. Use `retouch inspect PHOTO OP --revision REV --roi X,Y,W,H --view VIEW -o NEW.png` for these views.

| View | What to inspect |
| --- | --- |
| `compare`, `low-frequency`, `high-frequency` | Native input and output and the input bands. The high-frequency PNG is a signed preview centered at 0.18 linear with 2× gain. Band PNGs are display artifacts. The working bands recombine within `2 × f32::EPSILON × max(1, abs(input), abs(low))` per linear RGB channel. A neutral edit is bit-exact. |
| `effect`, `smoothing-mask`, `luminance-difference` | Effective edit coverage, the applied smoothing weight, and signed luminance change. Red is brighter and blue is darker. |
| `texture-loss`, `over-retouch` | Local fine-detail loss and locations with a substantial loss under the 5 × 5 test used by batch review. Compare the marked regions with the native input to distinguish pores, noise and makeup. |
| `dodge-proposal`, `burn-proposal` | Separate candidate masks stored in alpha. Choose PNG or TIFF. Each mask uses the maximum correction in stops as full coverage and is available with `micro_tone:0`. Proposals are derived from the input and operation strength. |

Render the proposal at 16 bits after setting the operation to the intended strength.

```sh
openretouch --json --project session.orp retouch inspect PHOTO OP --revision REV \
  --view dodge-proposal --bits 16 -o dodge.png
```

Use `masks resolve` with `type:"import"` and `channel:"alpha"` for a full native image. For a crop, use `type:"patch"` with the mapped source ROI and an empty base mask. Review, refine or narrow the coverage. Apply it through a separate existing `dodge` or `burn` operation with a small EV value and the same hard protections. Avoid applying both a micro-tone correction and its proposal over the same spots unless that is intentional. Use `review batch` on the edited revision and check native crops before export.

### Reduce skin glare

Review a target mask covering the reflection and its transition into diffuse skin. A feathered edge and exclusions or protections for nearby features help confine the edit. Optionally review a second mask over nearby unaffected skin in the same light. Use its ID as `reference_mask` to estimate the highlight threshold and restore color in washed-out areas. Without a reliable reference, the tool estimates diffuse skin from lower-brightness samples inside the target and avoids applying an uncertain color estimate. A tight mask entirely inside a bright reflection can leave too little evidence. Clipped source texture cannot be recovered.

Save a revision trial request as `glare-trial.json`, substituting IDs from the photo and its reviewed masks. Use a lower operation strength for facial glow, or increase it for a stronger reflection on the body. The adjustment works on the native source grid before crop, lens or projective transforms, like the other retouch tools.

```json
{
  "photo": "PHOTO_ID",
  "expected_revision": "CURRENT_REVISION_UUID",
  "edits": [{
    "action": "add",
    "strength": 0.35,
    "adjustment": {
      "type": "retouch",
      "parameters": {
        "tool": "skin",
        "correction": {"type": "glare_reduce", "reference_mask": "REFERENCE_MASK_UUID"}
      },
      "masks": {"target": "TARGET_MASK_UUID"}
    }
  }]
}
```

```sh
openretouch --json --project session.orp schema skin-correction --variant glare_reduce
openretouch --json --project session.orp review trial-edits glare-trial.json \
  --compare-roi 200,300,320,240 --artifacts-dir review-evidence
openretouch --json --project session.orp review accept-edits glare-trial.json --request-id glare-1
```

Choose an ROI on the final revision canvas. Review the aligned 16-bit PNG at native scale and tune the trial strength before acceptance. Later, change the saved strength with `op update PHOTO OPERATION --strength 0.5 --expect-revision REV`.

### Harmonize skin color

Use `correction.type:"harmonize"` for a spatial color correction on a reviewed skin mask. Use `chroma_match` when you need a uniform, luminance-preserving shift to an explicit OKLab color anchor. Work on one subject at a time. Use separately reviewed masks and references for differently lit areas of the face, neck, chest, shoulders, or arms. For adjacent areas under similar light, use one combined mask to avoid fading each side of a shared border. Refine the mask before adding the operation, and apply hard protection wherever makeup, straps, jewelry, hair or another person must remain exact.

```json
{
  "type": "retouch",
  "masks": {
    "target": "NECK_MASK_UUID",
    "protections": [{"mask": "STRAP_MASK_UUID", "mode": "hard", "strength": 1}]
  },
  "parameters": {
    "tool": "skin",
    "correction": {
      "type": "harmonize",
      "settings": {
        "references": [
          {"source": {"type": "region", "masks": {"target": "CHEEK_MASK_UUID"}}, "weight": 0.75},
          {"source": {"type": "named_sample", "id": "SAMPLE_UUID"}, "weight": 0.25,
           "tone": "midtones"}
        ],
        "hue": 1,
        "chroma": 0.85,
        "luminance": 0,
        "scale": 96,
        "limit": 0.035,
        "transition": 18,
        "shadow_protection": 1,
        "highlight_protection": 1
      }
    }
  }
}
```

- Use `op add ... --strength` for overall amount. `hue` and `chroma` set the amount of color-angle and color-intensity correction independently. These strengths and `luminance` are in 0–1. The luminance default of 0 holds linear Rec.2020 brightness. A positive setting applies a gentle exposure match from the midtone reference while retaining light and shadow structure.
- `scale` controls the spatial neighborhood in source pixels (8–1024). `limit` caps the chromatic move in OKLab a/b (0–0.12). `transition` softens the edit inside the existing mask and around hard protection (0–128 source pixels). It can be zero when the saved transition already fits the photo. `shadow_protection` and `highlight_protection` each default to 1 and taper strength at luminance extremes.
- A reference can be a local `region` with exclusions and protection, a `named_sample`, an explicit `oklab` triplet, or `{"type":"target"}` to use the current photo's own target distribution. With omitted settings, the default uses that last source to reduce local casts. Use `samples save` to capture a named swatch from a pinned photo revision or imported reference. Sample clean skin and exclude makeup and other features in the sample region. Use `tone:"auto"` to use all available bands, or choose `shadows`, `midtones`, or `highlights` to route a swatch to a specific band. Weights are relative within each band. Masked swatches sample covered pixels directly. Earlier samples without a skin profile use their stored color anchor. Resave a swatch with an empty distribution to rebuild its tonal statistics from the source.
- Run `retouch report PHOTO OP --revision REV` for the settings, effective strength and scale, reference and target statistics, gamut-limited pixel count, unresolved areas, and measured working-space changes. Each distribution gives L, a/L and b/L percentiles. A reference with too few eligible samples is identified in the report. A target without enough eligible pixels is left untouched.
- Run `retouch inspect PHOTO OP --revision REV --roi X,Y,W,H --view VIEW -o NEW.png` for native `compare`, `effect`, `chroma-difference` or `luminance-difference`. The chroma map's linear gray reaches full scale at 0.05 OKLab a/b delta. The luminance map marks brighter pixels in red and darker pixels in blue at 12× gain. Use `review batch` with a reviewed coverage intent to look for missed skin or boundary leakage. Adjust the mask or add local curves, color edits or an external patch as needed.

An imported semantic preset can reuse `target` or explicit `oklab` references. For a fresh reference on each photo, use `{"type":"semantic","region":{"role":"client","region":"cheeks"}}` inside a reference's `source`. Bind reviewed target and reference regions to the role on each photo before running `presets synchronize` or `styles apply`. Synchronization saves the bound mask IDs per photo, scales the spatial settings to the target, and keeps local overrides under the existing rules. The style strength multiplies the operation strength. Reapplying the preset updates its existing slot. See the [photographic validation](ARCHITECTURE.md#source-grid-retouching).

### Reshape a face or body contour

Use `schema contour-reshape` and `retouch reshape PHOTO FILE --expect-revision REV --request-id KEY`. Inspect `vision overlay` and `subjects show`, then choose points on the **visible outer edge** in a native-resolution crop. For side-specific regions, use `subjects correct-laterality` only after checking the person's own left and right. The command accepts these region objects.

| Region | What it uses |
| --- | --- |
| `{"type":"face"}` | Lower-cheek and jaw edges on a frontal or mildly turned face. The eye line, brow, nose, mouth and chin anchor the expression. |
| `{"type":"waist"}` | A visible side of the lower torso between the shoulders and hips. The shoulders and hip joints stay pinned. |
| `{"type":"leg","side":"left","segment":"thigh"}` | A visible outer edge between the hip and knee. `"lower_leg"` uses the knee and ankle. Choose either confirmed side and avoid an overlapping limb. |
| `{"type":"upper_arm","side":"left"}` and `{"type":"forearm","side":"left"}` | The visible contour between the selected shoulder and elbow, or elbow and wrist. Visible hand points are anchored. |
| `{"type":"shoulder","side":"left"}` and `{"type":"hip","side":"left"}` | One side of the torso near the visible attachment. Nearby arm overlap requires review. |

Optional `retouch propose-contour PHOTO FILE --revision REV` uses the existing analysis. The JSON input contains `subject`, `region`, and a candidate `radius` in source pixels. Use `schema contour-proposal-request` and `schema contour-proposals`. The result lists candidate segments, inward and outward unit vectors, native edge contrast, suggested influence rectangles, anchors, any verified protection masks, and geometry conflicts. Use each candidate's `influence` rectangle as a native `inspect roi` crop and check its edge against the source and vision overlay. Choose, change, or discard individual points before submitting the reshape. Proposing contours leaves the project revision intact.

Prepare a reviewed transition mask in the current native stage. It should include enough nearby visible pixels for the edge to move smoothly. Add hard protection masks for relevant hair, features, joints, garments, other people, or straight background edges. Inspect both the contour and the mask before applying the edit. A previous disjoint reshape can remain in the revision. For subsequent shapes set `"stage"` in the mask request to the number of operations in the selected revision, including disabled ones. Stage 0 is the original native grid and remains the default. Draw the mask on the rendered current stage and choose an area clear of the earlier field. Model regions still use their analysis grid. A combined or refined mask on the edited canvas uses inputs drawn at that same nonlinear stage.

```json
{
  "subject": "SUBJECT_UUID",
  "region": { "type": "waist" },
  "contour": [{ "x": 1444.5, "y": 2050.5 }],
  "inward_pixels": 5,
  "radius": 72,
  "masks": {
    "target": "TRANSITION_MASK_UUID",
    "protections": [{ "mask": "BACKGROUND_LOCK_UUID", "mode": "hard", "strength": 1 }]
  }
}
```

Use 1–5 well-separated contour points and an 8–512 px brush radius. Set `inward_pixels` to a positive number for inward motion or a negative number for outward motion. For two opposite points on the same cross section, supply `width_target` instead, such as `{"unit":"percent","change":-2.5}` or `{"unit":"pixels","change":-12}`. A negative width change narrows the section. Both modes limit each edge move to 0.5–40 px, 18% of its effective radius, and 5.5% of the qualifying landmark span. `maximum_displacement` is an independent limit from 0.25–256 px. A shape with unclear landmarks, overlapping people or limbs, or a field that cannot reach the qualification range produces `retouch_needs_review` before a new revision is saved. For profile faces, head size, eyes, or other changes outside the qualified semantic areas, use reviewed manual controls and protect unaffected features.

Run `retouch report PHOTO OP --revision REV` and read `warp.anatomy` for measured motion in source pixels. When the points define a cross section, `warp.anatomy.width` includes before and after widths and requested and achieved changes in pixels and percent. Check `warp.refinement.unresolved_contour_points` for zero-based indices that missed the requested motion by more than 5% or 0.05 px, whichever is larger. Review the full image with `inspect compare`, and use `retouch inspect` with a native ROI and the `landmarks`, `grid`, `protection`, `constraints`, and `silhouette` views. In the silhouette view, red is the original model boundary, green is its warped location, and yellow marks overlap. A protection mask fixes hair, seams, straps or background geometry where required. Clothing inside allowed support can move with the contour.

Use `--view exposed-background` to locate model-estimated newly exposed pixels in orange. For a small verified region on the reshaped canvas, author narrow inpaint strokes with a hard-bounded target. `retouch repair-exposure PHOTO FILE --expect-revision REV` accepts the immediate semantic liquify operation as `reshape`, the authored `strokes`, and `masks` on the current native stage. Inpaint can interpolate suitable observed color gradients and continue visible lines. Its reconstructed pixels are spatial estimates. Check `repair_issues` and `--view unresolved-repair` for skipped pixels. If all requested samples fail, the existing reshape stays current. For a complex texture or remaining region, use reviewed donor healing or the `external prepare` workflow.

For reusable color and texture recipes, use the existing semantic preset format with a retouch adjustment and role-based `semantic` selectors. Omit photo-specific `masks` inside the preset. The synchronizer builds masks per photo and scales an authored filter radius relative to a 1,000 px short side of the target mask bounds. Safe presets include portable skin settings, frequency separation and mask-only dodge or burn. Author clone coordinates, spot repairs and deformation separately per photo. Reapplying a preset preserves photo overrides and stable slots.

Use `retouch inspect PHOTO OP --revision REV --view effect` for effective retouch coverage. For a point-donor repair, read the authored point in `op list PHOTO --revision REV --operation OP` and use the `donors` view when it samples the same photo. The report's `donors` array lists ranked automatic candidates.

The left panel is the operation input and the right panel is its immediate output. Reports identify the exact revision and operator version and include effective bounds, pixel and color deltas, and geometry diagnostics when applicable. `difference` amplifies pixel deltas for inspection. `grid` and `displacement` visualize the inverse map. The liquify effect view reports normalized displacement instead of brush opacity. `high-frequency` centers the signed RGB residual at 0.18 linear with gain 2 for display. Use normal ROI or export for final pixels and `masks overlay` to inspect a source protection. Numerical results describe the operation. Review the photographs for seams, repeated texture and silhouette changes.

[Executable retouch workflow](../examples/retouch-workflow.sh)

## Inspect and export

Choose new output paths outside the project with an existing parent. JPEG is 8-bit and composites transparency onto linear black. PNG and TIFF have straight alpha and default to 16-bit, with `--bits 8` available. The default embedded profile is sRGB. Choose `--profile display-p3`, `adobe-rgb`, `prophoto-rgb` or `--icc FILE` for a compatible RGB ICC. `profile display-p3` and `profile --icc FILE` report the destination profile identity. `photos show PHOTO` reports the source profile, assumptions and EXIF fields.

The metadata policy defaults to `strip`. `--metadata copyright` copies the creator and copyright fields. TIFF exports preserve separate photographer and editor credits when the source supplies both. `--metadata camera` adds capture time, camera, lens and exposure fields. `--metadata custom --metadata-fields capture,gps --metadata-tags Artist` selects safe groups and individual EXIF names. GPS requires an explicit selection. Export bakes orientation into the pixels and verifies dimensions, depth, embedded profile and selected metadata before publication.

```sh
openretouch --project session.orp inspect image PHOTO --max-edge 1200 -o preview.png
openretouch --project session.orp op exposure PHOTO --ev 0.5
openretouch --project session.orp inspect compare PHOTO -o before-after.png
openretouch --project session.orp history undo PHOTO
openretouch --project session.orp project info
openretouch --project session.orp export PHOTO -o final.tiff --profile display-p3 --metadata camera
```

Replace `PHOTO` with the imported photo’s ID. This short example undoes its exposure before export, so `final.tiff` uses the original revision. For a full command sequence with parsed IDs, expected revisions, retry keys, reopening and export, run `examples/workflow.sh /path/to/photo.jpg /path/to/new-output-directory` with `openretouch` and `jq` on `PATH`.

Crop edges use floating-point source-oriented coordinates after EXIF orientation correction. When you map the corners of a preview back to the source, the new crop can share an edge with the existing crop even if the coordinates round slightly. Scaled inspection previews and contact sheets use premultiplied linear-light area filtering to reduce aliasing. New render plans record this filter, and older saved jobs keep their original preview filter when retried. Native ROI coordinates are integer offsets in the full-size *revision* render. For projective panels use the saved homography through `coords map`. `inspect operation PHOTO OP` renders the selected revision with the operation bypassed on the left. `inspect clipping PHOTO` marks shadow clipping in blue and highlight/channel clipping in red. `inspect contact PHOTO_A,PHOTO_B --sort capture-time` produces a labeled thumbnail sheet. Without `--sort`, panels follow the supplied ID order. Use `--sort imported` for import order and add `--descending` to show the most recently imported photos first. Image, ROI, comparison and contact-sheet results include each panel’s revision UUID, artwork bounds and source bounds. `coords map JOB --x 0.5 --y 0.5` maps the first pixel center of a single image back to the source. Use `--panel` for additional panels and `--direction to-artifact` for inverse mapping. For evidence outside a render job, pass one saved mapping object as `coords map --mapping MAPPING.json --x X --y Y`. Use the full artifact coordinates when the mapping covers a panel at a nonzero offset. See [Architecture](ARCHITECTURE.md#coordinates).

[Run or compare the photographic quality benchmark](ARCHITECTURE.md#r7-photographic-quality-benchmark) to inspect real-photo operations and evidence at source resolution.

## Review a batch of edited photographs

Use `review batch` to focus inspection on mask spill, missing coverage, abrupt skin transitions, detail loss, clipping, repair artifacts, local deformation and patch mismatches.

Use the delivery profile for final clipping review.

```sh
openretouch --json --project session.orp review batch --photo PHOTO --issue clipping --profile srgb
```

The operation priority, source and operation bounds, and intermediate measurements remain in each finding. Read `final_assessment.status` for `still_present`, `resolved`, or `not_verified`. Findings with confirmed final clipping appear first. The final check tests the same clipping endpoint on corresponding pixels that newly clipped at the attributed operation. It accepts matching grids and integer crops that retain the complete region. Other remapping, partially removed regions, insufficient opaque samples, and findings with no equivalent final-image check are labeled `not_verified`. Use `--profile`, `--icc` or `--gamut-compression` to match the output color conversion. The check uses the native final render before export resizing, watermarks, quantization and codec compression.

```sh
openretouch --project session.orp review batch --json
openretouch --project session.orp review batch --photo PHOTO_A,PHOTO_B --limit 20 \
  --artifacts-dir review-evidence --artifact-limit 6 --contact-sheet --json
openretouch --project session.orp review inspect PHOTO FINDING --revision REV \
  --operation OP --context 48 --diagnostics --artifacts-dir review-evidence --json
```

Batch defaults to the entire project at each photo's current revision. Use `--photo` to narrow the batch and `--revision original` or `--revision REV` to pin it. Use repeatable `--target PHOTO=REV` for different saved revisions, including two revisions of the same photo. Use `--operation UUID[,UUID]` for specific edits or `--group UUID[,UUID]` for a retouch group or preset. When used together both filters apply. Use `--issue` with the JSON issue names, `--min-priority medium` or `high`, and `--limit` to reduce the returned list. The counts and per-operation check status remain available even when the finding limit is zero.

Each finding includes the photo and revision IDs, operation UUID, input and output stage keys, mask roles, source-oriented bounds and measured evidence. Read `attribution[].assessment` alongside the finding assessment. A warp can be the confirmed source of measured displacement while its photographic effect still requires visual review. Mask leakage, patch residuals and texture loss can be evidence of a defect when interpreted against the requested edit. Each correction option names a CLI command and the supported fields to consider.

Use `photos[].operations[].effect` for requested and effective graph strength and sampled changed or unchanged weight-bearing pixels. Per-operation checks, selection problems and errors identify unsupported stages, unavailable evidence and stale, empty or provisional masks. Findings identify affected bounds for protection conflicts, missing coverage and renderer-reported partial or failed reconstruction. Sampling can miss small or low-contrast defects. A quiet report leaves photographic acceptance to the caller.

A masked tone, skin or frequency operation can inherit coverage intent from a ready subject or scene selection through its refinement chain. For a manual shoulder or neck correction, pass `--intent intent.json` with reference mask IDs from the applicable photo and input stage. Choose the intended area and any independent keep-out regions such as a wall or clothing. An explicit `excluded` reference takes precedence where it overlaps `expected`. Leave other deliberate differences outside `expected` or use the operation's exclusions and protections. Coverage without usable intent is reported as unevaluated. Inspect stale or provisional references before reusing them.

```json
[
  {
    "operation": "95dc06a6-4555-485b-a5d5-29297985af29",
    "expected": "a5a9751b-e6bb-4968-a920-5267228383ca",
    "excluded": ["62f61c68-6bf3-447d-b88f-c04c9306adc8"]
  }
]
```

Evidence PNGs show the original, operation input, effective weight with hard protection marked in red, immediate operation output, amplified difference and final revision. Each panel covers the same area. Batch evidence fits panels within 360 pixels by default. Use `--native` for batch evidence or `review inspect` for a native crop of one finding. `--context` adds surrounding native pixels. Use the panel mappings to relate an annotated pixel to the orientation-corrected source. A final crop with integer translation preserves exact pixels. Rotated or perspective-corrected views can be resampled onto the operation grid. A nonlinear retouch warp can make original or final correspondence unavailable. A missing dependency in a later edit, such as a patch asset, can make the final panel unavailable while the operation panels are still usable. See the artifact's `limitations` before comparing panels.

Use `review batch --include-operation` with artifact output to retrieve the editable definitions for the findings that get crops. Use `review inspect --include-operation` for an individual finding. Add `--diagnostics` for applicable clipping, OKLab and luminance changes, texture loss, displacement or registration panels. A skipped repair can also publish `artifact.region_mask`, a 16-bit grayscale PNG at native scale with the matching operation ROI and mapping. The PNG contains the union of reported skipped pixels inside that finding's bounds. Review verifies evidence and mask checksums before reusing the artifacts.

### Evaluate and verify a correction

1. Save a `correction-trial-request` with the photo, accepted revision and stable operation ID. Set `adjustment` to a complete replacement from `schema adjustment`, `strength` to the absolute operation strength, or `enabled` to the desired state. The existing adjustment schema carries revised masks, paths, donors, warp constraints and external patch blend or alignment fields.
2. Run `review trial trial.json`. Pass the earlier `--intent FILE`, `--operation OP` and optionally a prior `--finding ID`. Add `--compare-roi X,Y,W,H` on the **final revision grid** for a native comparison alongside the full-photo preview. With no ROI, the comparison is the full preview. Both panels identify the revision and the source mapping where available. The proposed revision ID labels trial evidence and has no saved history entry. A changed dependency that needs re-anchoring can prevent the trial from rendering.
3. Review the comparison and verification. Run `review accept trial.json --request-id ID` to commit the evaluated definition through the same guarded operation update used by `op update`. Acceptance checks that the proposed graph can render before committing. A stale accepted revision fails with `revision_conflict`. Reject a proposal by leaving it unaccepted. The trial definition and evidence are ordinary files and can be retained. The accepted revision and redo history stay in place until an explicit mutation.
4. Add `--verify --finding ID --intent FILE` to `review accept` to recheck the pinned accepted result in the same call. Without `--operation`, this verifies the trial operation. The receipt gives the committed revision and either the verification or a separate verification error. You can also run `review verify PHOTO --before OLD_REV --finding ID --operation OP --intent FILE` on a committed result. It rechecks changed stage pairs and their dependents, returns current findings, and relates earlier findings to the new evidence. Omit `--operation` and `--finding` to check prior findings across the photo. `still_present` and `reduced` describe overlapping evidence. `no_longer_detected` reflects the detector threshold. `superseded` identifies an absent or inactive operation. `not_reliably_evaluable` identifies an unavailable check, dependency or spatial correspondence. Unchanged measurements can be reused and new problems can appear in affected operations.

```json
{
  "photo": "PHOTO",
  "expected_revision": "REVISION_UUID",
  "operation": "OPERATION_UUID",
  "strength": 0.5
}
```

### Recover stale retouch dependencies

A guarded `op apply` or review acceptance that changes the input to an active repair or reshape rejects the candidate and retains the current revision. Inspect `error.context.affected_operations` for the affected IDs, their authored and candidate input stage keys and transforms, and the recovery actions. The list follows graph order.

For an upstream glare strength change, save this as `recover.json` with the current photo and operation IDs.

```json
{
  "photo": "PHOTO_ID",
  "expected_revision": "CURRENT_REVISION_UUID",
  "edits": [{"action": "update", "id": "GLARE_OPERATION_UUID", "strength": 0.45}]
}
```

```sh
openretouch --json --project session.orp review trial-edits recover.json \
  --compare-roi 200,300,320,240 --artifacts-dir recovery-evidence
```

The proposal can reuse existing parameters on a changed prefix when the transform is unchanged. The returned `preview_reanchors` lists the operations rendered with provisional anchors. Re-run the trial with a native ROI for each important area and inspect the new contours or donors. If the current revision is already stale, the trial compares with the nearest dependency-valid ancestor and reports its ID as `comparison_revision_id`.

Add a `reanchor` array to the request with the operation UUIDs whose parameters you want to keep against the new input. To revise a retouch or its masks, add an `update` with a replacement `adjustment` after the upstream edit. Use `enabled:false` to set aside a downstream operation. Refresh any stale selections and revise operations whose coordinate grid changed. An omitted re-anchor remains subject to the dependency guard during acceptance.

```sh
openretouch --json --project session.orp review accept-edits recover.json --request-id recover-1
```

Acceptance verifies the candidate render and the expected revision before committing one new revision. The previous revision remains available in history.

### Recover an unresolved region

Use `artifact.region_mask` or the finding's source bounds and mask IDs to constrain the remaining work. If you remove or disable a failed stroke, retain the successful strokes in the same operation. For an aligned native final grid, `recovery.prepare` is a definition for `external prepare`, with the finding region, contextual padding and applicable saved masks. Refresh its revision if an intervening edit was approved. Use `masks export MASK --roi X,Y,W,H` when you need individual source masks. A repair mask can be imported with a `patch` mask definition, matching the saved source rectangle and `channel:"gray"`. Omit `input` to make coverage outside the crop zero.

Process the pinned pixels independently, then use `external import`, `external compare`, `external align` as needed, and `external apply` with the narrow target mask and the accepted revision guard. If the current final grid has a nonlinear warp, use the operation-grid evidence and an explicitly pinned, aligned input stage when preparing the patch. Recheck the accepted result with `review verify` and inspect the composite at native scale.

Review reads saved edits and can write disposable measurements and requested evidence. Use the same intent when revisiting a finding. Batch `--roi` filters by source-region intersection and can omit findings that have no verified source mapping. Warm review still checks source and mask integrity. Restore missing assets from a verified backup, or explicitly prepare new dependencies and update the operation.

Use `schema review-intent`, `schema review-report`, `schema review-finding`, `schema correction-trial-request`, `schema correction-trial`, and `schema review-verification` for the JSON contracts. [Photographic benchmark](ARCHITECTURE.md#r7-photographic-quality-benchmark)

## Agent protocol

Pass `--json` for one JSON document on stdout. A success has `status: "ok"`, `schema_version: 1`, `result.kind` and `result.data`. An error has `status: "error"`, `schema_version: 1`, `error.code` and `error.message`. Interpret the code and exit status programmatically. `openretouch schema response` prints the envelope schema. `openretouch --json schema response` wraps it at `result.data`. Use the `adjustment`, `raw-settings`, `sample-input`, `sample-region`, `match-settings`, `preset`, `preset-targets`, `preset-sync`, `graph`, `coordinates`, `artifact`, `render-request` and `photo-query` schemas for specific data contracts. The [Photo Retoucher skill](../skills/photo-retoucher/SKILL.md) provides an agent workflow.

| Exit | Code family |
| --- | --- |
| 0 | Success |
| 1 | I/O, database or internal failure |
| 2 | Invalid command, arguments or graph |
| 3 | Missing project, photo, revision or job |
| 4 | Project already exists, output collision, request conflict, revision conflict, job conflict, stale mask or mask needs review |
| 5 | Unsupported capability, file format, color profile, schema version or inference failure |
| 6 | Invalid project or image, changed or missing source/artifact |
| 7 | Canceled render or analysis |

Revision conflicts include the current and expected revision IDs. Compound errors include the photo and zero-based step index when applicable. Read `error.context.recovery` when present.

### CLI response changes in R21

`capabilities`, `op list`, and persisted `batch plan/show/run/resume` return summaries by default. Pass `--details` for the previous full response on these commands. `batch plan --dry-run` still includes planned actions and paths. `review discard` was removed because trials never change accepted state. These CLI changes require no project data conversion.

Use a unique `--request-id` for each intended mutation. For project, photo, RAW, reference, sample, preset, mask, subject and job mutations, the same key and arguments retrieve the saved result, including after reopening. Different arguments with the same key return `request_conflict`. Use `--expect-revision` on operation and history mutations to reject edits based on stale state.

### Render recovery

When a render fails or the process is interrupted, use `jobs list` and `jobs show` to locate the job. Ordinary render failures also include `error.job_id`. An interrupted render can still appear as `running`.

Use `jobs cancel JOB` from a second process to stop a running attempt. Cancellation takes effect at the next render checkpoint and preserves any independently published jobs. Run `jobs verify JOB` to read the artifact record after checking that its published file still matches the recorded checksum. Missing or modified exports return an error.

Once the worker has stopped and the cause is resolved, run `jobs retry JOB`. It uses the same saved revisions. If a new attempt is needed, the CLI removes the previous attempt’s partial file before rendering again. A prepared job can finish publishing its staged file. If another worker still holds the job lock, retry returns `job_conflict`.

Replaying the original render request checks the existing job and verifies its output file if it succeeded.

### Memory budget

Set `OPENRETOUCH_MEMORY_MIB` to a raster budget from 64 to 65536 MiB, default 3072. Cold high-resolution processing needs more memory. On macOS, OpenRetouch stops RAW conversion when the backend process group’s sampled resident memory exceeds the budget. Linux applies the budget as a child-process address-space limit. Set `RAYON_NUM_THREADS` to cap CPU workers.

A native ROI can use a much smaller budget when a previous render has cached the same revision. After rendering the original revision once with the normal budget, use this command to export a small TIFF crop with its camera metadata. Adjust the rectangle to fit the revision.

```sh
OPENRETOUCH_MEMORY_MIB=64 openretouch --project session.orp inspect roi PHOTO \
  --revision original --x 130 --y 125 --width 512 --height 512 \
  --profile display-p3 --metadata camera -o crop.tiff
```

## Integrate an external image edit

Use a native edit when it solves the problem. For a difficult detail or a different processing technique, prepare inputs in OpenRetouch, run the chosen tool independently and import its result. The [executable example](../examples/external-workflow.sh) exchanges PNGs with ImageMagick. The same commands accept output from a script, editor or image model.

1. Run `schema external-request`. A preparation can identify the original, current or saved revision. Omit `stage` for the final rendered result, use 0 for the developed source, or specify the number of operations to include. Omit both `crop` and `masks` for the full native stage. Provide a stage-pixel `crop` to specify a region or provide `masks` to use the effective target bounds. Optional `padding` expands the crop and clips it at the image edges.
2. Run `external prepare REQUEST.json --request-id KEY`. Read the returned manifest and open the prepared image, grayscale masks and references from their checksummed paths relative to the project. Default output is tagged 16-bit sRGB PNG with metadata stripped. Use `format: "tiff"` and standard output options for TIFF, a different color profile, or a different bit depth. The exported mask PNGs are 16-bit grayscale with white as coverage. The effective mask combines target, exclusions and protection according to the stored mask rules. The manifest also lists the individual masks by role. The prepared image includes context. Its effective mask shows where editing is permitted.
3. Pass those files to the tool you choose. Keep their original coordinate relationship or record the conversion. The preparation manifest records the stage size, crop, source-oriented mapping, color information, source checksum and revision. The mapping uses the same projective and lens conventions as other OpenRetouch artifacts. Liquify has its own stage transform identity, so use its rendered grid for edits made after reshaping.
4. Run `schema import-external` and `external import IMPORT.json --request-id KEY` for each candidate. The JSON requires `preparation` and `path`. JPEG, PNG, TIFF and supported HEIC images are accepted. OpenRetouch uses the embedded profile and orientation, preserves alpha and stores the normalized pixels in the project. By default the whole candidate maps to the prepared crop. Use `content` to select a rectangle of its oriented pixels and `placement` to select the destination rectangle in the prepared stage grid. The destination must fit the prepared crop. Prepare the whole image when the result can cover the full frame. An optional `label` helps identify results.
5. Compare with `external compare PREPARATION` at 100% zoom. Use `--candidate UUID` for selected alternatives, `--view context` for the full photograph, `--view masks` for target and protection, `--view difference` for luminance changes, and `--view diagnostics` for luminance, chromatic and texture differences. The returned panel mappings locate each panel on the source. Changed bounds and placement are reported in native stage pixels. Outside-mask and hard-protection counts are deterministic. Boundary brightness and detail differences are visual-quality indicators. Check seams, texture and alignment in the native images.
6. Use `external decide PREPARATION CANDIDATE accepted|rejected|pending` to record review. The photo changes only after `external apply APPLICATION.json --request-id KEY`, which requires the current `expected_revision`. Use `schema patch-application` to see the fields. `index` selects where to insert the patch. `replace` switches the candidate or settings on an existing operation. Supply `placement` to reposition or rescale the stored candidate. Any new placement must fit the stage. A changed input stage requires explicit `allow_stale` when applying an older candidate.
7. Use `op update` for strength and enable or disable, and use a revised `external_patch` adjustment or `external apply` with `replace` for masks and blend settings. Imported alpha and independent masks both control coverage. `blend` adds opacity, stage-pixel translation, inward feathering, luminance, color and contrast matching, detail retention and optional screened gradient blending. `blend.restoration` accepts a separate local mask, feather and strength to recover pixels from the prepared input. Keep its target within the prepared crop.
8. Run `external inspect PHOTO OPERATION` to check dependencies. A changed color or content prefix is `stale`. Integer crops with compatible deformation are `safely_remappable` when the placed patch still fits. Other geometry changes need review and explicit realignment. Use `external evidence PHOTO OPERATION --view masks` to see the active target, protection and restoration in green, red and blue. Historical rendering, undo, redo and offline export all use the saved project assets.

### Register a returned patch

Use `schema external-alignment-request`, then run `external align ALIGNMENT.json` after import.

```json
{
  "preparation": "PREPARATION_UUID",
  "candidate": "CANDIDATE_UUID",
  "evidence": true,
  "overlay_opacity": 0.45
}
```

The report gives the pinned revision and stage key, placement, content rectangle, coordinate mapping, overlap, inlier counts and spans, matched points, and residuals in native stage pixels. Evidence includes a native reference and aligned return, an opacity overlay, a red/cyan edge overlay, feature locations, and a map of displaced, unresolved and excluded cells. Use `stable_regions` to limit matching to crop-local rectangles with useful structures. Prepared target masks exclude intended modifications. Prepared exclusions and protections can supply stable features. The `source_mapping_limitation` field identifies stages where source coordinates cannot be verified.

- `qualified` exposes a zero-based `reliable_proposal` index. Check the evidence before committing the matrix.
- `local_inconsistency` exposes a global fit and regions that still disagree. Restrict the patch mask to usable content or obtain a better result. An unresolved region may also contain a repeated pattern, an occlusion or too little detail.
- `ambiguous` and `insufficient_context` have no reliable proposal. Try a different stable region, provide manual points or keep the original placement.
- `mode: {"type":"original"}` inspects the original placement. Its nominal matrix fits each candidate dimension independently to the placement. For proportional placement use a matrix with the same scaling on both axes and a translation of your choice.
- `mode: {"type":"manual","model":"translation","points":[{"candidate":[82.5,61.5],"reference":[80.5,59.5]}]}` fits explicit matches. The minimum is one point for `translation`, two distinct points for `similarity`, and three well-spaced, noncollinear points for `axis_scale` or `affine`. Supply additional points to check residuals.
- `mode: {"type":"inspect","transform":{"matrix":[[1,0,-2],[0,1,-2]]}}` evaluates a specified matrix. Original, manual and inspect modes report `user_specified`. Run more than one inspection to compare alternatives at the same opacity.

Coordinates refer to pixel edges, with the center of the first pixel at `[0.5, 0.5]`. Subtract the candidate `content` origin from an oriented candidate coordinate and the requested `placement` origin from a stage coordinate. A matrix maps `[x,y]` in candidate content to `[a*x+b*y+c, d*x+e*y+f]` in placement pixels. The explicit `placement` must be the same when requesting and applying a matrix. The existing `blend.offset` adds integer stage translation after placement.

Accept a transform by copying `proposals[N].transform` into `blend.alignment` in the `external apply` definition. Edit those matrix values for a different transform or omit the matrix to keep nominal placement. Discard a proposal to reject it. Registration and inspection leave the active revision unchanged and the candidate available for later work.

### Composite an aligned patch

External applications use single-pass resampling. Omit `blend.alignment` for nominal placement, or supply a reviewed matrix for subpixel registration. Compositing settings are independent of alignment. Migrating a saved patch can change pixels when its return grid differs from placement or its saved alignment leaves transparent samples. Unsupported samples now preserve the underlying photo.

```json
{
  "preparation": "PREPARATION_UUID",
  "candidate": "CANDIDATE_UUID",
  "expected_revision": "REVISION_UUID",
  "blend": {
    "alignment": {"matrix": [[0.8166, 0, 1.2], [0, 0.8166, -0.4]]},
    "compositing": {
      "color": {"exposure": 0.8, "white_balance": 0.7, "illumination": 0.4},
      "seam": "multiband",
      "seam_radius": 7,
      "seam_strength": 0.85,
      "sharpness_match": 0.3
    }
  }
}
```

Version 2 renders from the original imported working pixels. Its sampler handles subpixel translation, aspect ratio, scale, rotation and affine placement in one pass. Candidate alpha, placement, target, exclusions and hard protection constrain every blending method. Optional color strengths from 0 to 1 control exposure, luminance, white balance, local color, contrast, hue, chroma and illumination. The fit uses compatible overlapping context outside the modification masks, with a perimeter fallback for unmasked inputs. Too few or spatially isolated samples leave the fit neutral. Imports already honor the decoder's ICC profile, sample precision, orientation and transfer function. Color matching operates in the project's linear working space. For newly authored basic blends, `blend.luminance_match` is a finite strength from 0 to 1 and defaults to 0. Previously saved finite values retain their rendered meaning.

Use `alpha` for precise alpha compositing, `edge_aware` to soften a supported boundary with less attenuation on strong native edges, or `multiband` to also blend low-frequency residuals near the supported boundary. Use `detail_restore` inside `compositing` with a separate narrow `masks`, `strength` and optional `feather_pixels` to bring back pinned high frequencies in compatible areas. Keep successfully removed defects outside that mask. The existing `blend.restoration` control copies pinned pixels, including their underlying color and tone. The independent `sharpness_match` control estimates a fine-detail adjustment from the stable context.

Use `external evidence PHOTO OPERATION --view diagnostics` and its native and masks views after apply. The result identifies the photo, revision, preparation, candidate and operation. R9 `review batch` reports seam and supported local structural findings with source bounds when the stage has a verified source mapping. Use `replace` with the same operation and candidate IDs to refine placement, masks, color, blending or detail without repeating external processing.

A minimal region request and default import look like this:

```json
{"photo":"PHOTO","crop":{"x":320,"y":180,"width":180,"height":240},"padding":24}
```

```json
{"preparation":"PREPARATION_UUID","path":"/path/to/external-result.png"}
```

To apply the preferred candidate, provide its ID and the current revision:

```json
{"preparation":"PREPARATION_UUID","candidate":"CANDIDATE_UUID","expected_revision":"REVISION_UUID","blend":{"feather_pixels":6}}
```
