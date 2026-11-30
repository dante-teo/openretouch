# OpenRetouch

OpenRetouch is a headless photo editor for people and AI agents. R1 supports importing originals, inspecting and tagging photos, applying exposure and crop adjustments, moving between saved revisions, and exporting JPEG or PNG.

## Start a project

Build on Apple Silicon macOS with stable Rust (1.89 or newer), Cargo, and the Apple Command Line Tools. SQLite and Little CMS are built by Cargo.

```sh
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"
openretouch doctor
openretouch --project session.orp project create
openretouch --project session.orp import /path/to/photo.jpg
openretouch --project session.orp photos list
```

Copy imports store the unchanged source bytes within `.orp`. Reference imports use `import --reference` and verify the external source against its saved hash. Directories are scanned recursively for JPEG, PNG and TIFF, in name order. Nested `.orp` directories and symlink entries are skipped. Reimporting with a new request can create another photo with its own edit history while reusing the same copied bytes. Files and projects use UTF-8 paths.

## Commands

Run `openretouch --help`, then `openretouch <command> --help` or `openretouch <command> <subcommand> --help` for arguments, choices and defaults. `openretouch capabilities` lists available and unavailable features. `openretouch capabilities raw_import --json` returns `unsupported`.

| Command | Purpose |
| --- | --- |
| `doctor`, `capabilities`, `schema` | Check linked runtimes, discover features and publish JSON Schema |
| `project create`, `project open`, `project info`, `project validate` | Manage a `.orp` directory and verify original bytes and revision integrity |
| `import` | Import files or directories with optional `--reference` |
| `photos list`, `photos show`, `photos tag` | Find files and assign ratings 0–5 and flags `none`, `pick` or `reject` |
| `op list`, `op exposure`, `op crop`, `op update`, `op move`, `op remove` | Read or edit a photo’s ordered graph |
| `history list`, `history show`, `history undo`, `history redo` | Read immutable snapshots or move the current revision pointer |
| `inspect image`, `inspect roi`, `inspect compare`, `inspect contact` | Export a preview, native revision pixel rectangle, comparison or labeled contact sheet |
| `coords map` | Convert a subpixel point using a render job’s saved mapping |
| `render`, `export` | Produce a full-resolution image through the same renderer |
| `jobs list`, `jobs show`, `jobs cancel`, `jobs retry` | Inspect, cancel or recover persisted render work |

Photo commands accept either the short ID (`p-…`) or UUID. Render and history reads accept `--revision original`, `current`, or a revision UUID. List commands use `--limit 1..200` (default 50) and `--offset` (default 0). Photo sorting uses `imported`, `name`, or `rating`, with `--descending` when needed. Use `photos list --fields short_id,name,current_revision` to request selected fields.

Exposure is an absolute setting from −10 to +10 EV. An EV of `1` doubles linear-light RGB at strength `1`. Every operation has a strength from `0` to `1`. Setting crop strength below `1` moves its edges partway from the upstream image boundaries toward the requested crop. `op update --enabled false` bypasses an operation. `--index` is zero-based. Reordering, enabling or updating a crop can fail if it would put an active crop outside its upstream image.

## Inspect and export

Choose new output paths outside the project with an existing parent. The file suffix selects JPEG or PNG. PNG keeps 16-bit samples and straight alpha. JPEG is 8-bit and composites transparency onto black. Both embed an sRGB ICC profile. The copied or referenced original retains its metadata and bytes. Exported images carry the output ICC profile and have their orientation baked into the pixels.

```sh
openretouch --project session.orp inspect image PHOTO --max-edge 1200 -o preview.png
openretouch --project session.orp op exposure PHOTO --ev 0.5
openretouch --project session.orp inspect compare PHOTO -o before-after.png
openretouch --project session.orp history undo PHOTO
openretouch --project session.orp project open
openretouch --project session.orp export PHOTO -o final.jpg --quality 92
```

Replace `PHOTO` with the imported photo’s ID. This short example undoes its exposure before export, so `final.jpg` uses the original revision. For a full command sequence with parsed IDs, expected revisions, retry keys, reopening and export, run `examples/workflow.sh /path/to/photo.jpg /path/to/new-output-directory` with `openretouch` and `jq` on `PATH`.

Crop edges use floating-point source-oriented coordinates after EXIF orientation correction. When you map the corners of a preview back to the source, the new crop can share an edge with the existing crop even if the coordinates round slightly. Native ROI coordinates are integer offsets in the full-size *revision* render. Image, ROI, comparison and contact-sheet results include each panel’s revision UUID, artwork bounds and source bounds. `coords map JOB --x 0.5 --y 0.5` maps the first pixel center of a single image back to the source. Use `--panel` for additional panels and `--direction to-artifact` for inverse mapping. See [Architecture](ARCHITECTURE.md#coordinates).

## Agent protocol

Pass `--json` for one JSON document on stdout. A success has `status: "ok"`, `schema_version: 1`, `result.kind` and `result.data`. An error has `status: "error"`, `schema_version: 1`, `error.code` and `error.message`. Interpret the code and exit status programmatically. `openretouch schema response` prints the envelope schema. `openretouch --json schema response` wraps it at `result.data`. The `operation`, `graph`, `coordinates`, `artifact`, `render-request` and `photo-query` schemas describe specific data contracts. The [Photo Retoucher skill](../skills/photo-retoucher/SKILL.md) provides an agent workflow.

| Exit | Code family |
| --- | --- |
| 0 | Success |
| 1 | I/O, database or internal failure |
| 2 | Invalid command, arguments or graph |
| 3 | Missing project, photo, revision or job |
| 4 | Project already exists, output collision, request conflict, revision conflict or job conflict |
| 5 | Unsupported capability, file format, color profile or schema version |
| 6 | Invalid project or image, changed or missing source/artifact |
| 7 | Canceled job |

Use a unique `--request-id` for each intended mutation. For creation, import, tagging, editing, history changes and jobs, the same key and arguments retrieve the saved result, including after reopening. Different arguments with the same key return `request_conflict`. Use `--expect-revision` on operation and history mutations to reject edits based on stale state.

### Render recovery

When a render fails or the process is interrupted, use `jobs list` and `jobs show` to locate the job. Ordinary render failures also include `error.job_id`. An interrupted render can still appear as `running`.

Once the worker has stopped and the cause is resolved, run `jobs retry JOB`. It uses the same saved revisions. If a new attempt is needed, the CLI removes the previous attempt’s partial file before rendering again. A prepared job can finish publishing its staged file. If another worker still holds the job lock, retry returns `job_conflict`.

Replaying the original render request checks the existing job and verifies its output file if it succeeded.
