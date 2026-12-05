# App and renderer notes

Owner: app worker (`crates/app`, `crates/render`, `assets/`). Decisions taken
where SPEC.md is silent, the API the app still needs from the core, and how to
run and check the UI.

## How to run and check

| What | Command |
| --- | --- |
| App (OCCT) | `OCCT_DIR=$HOME/.cache/newtopo-occt/install cargo run -p newtopo [-- file.step\|scene.ntopo]` |
| App (no OCCT, no import) | `cargo run -p newtopo --no-default-features` |
| Real-model end-to-end run + screenshots | `newtopo-testmodels <models>` then `newtopo --shot <dir> --models <models>` |
| App with the synthetic sample loaded | `... -- --sample` |
| Headless UI screenshots (no window) | `cargo run -p newtopo --no-default-features -- --shot <dir>` |
| Real-window self-check: run, capture, quit | `... -- --sample --window-shot <png>` |
| Headless 3D render of the sample | `cargo run -p newtopo-render --example render_demo -- out.png [--preview --wire --flat --ortho --view top]` |
| Tests | `cargo test -p newtopo -p newtopo-render --no-default-features` |

Anything that touches the GPU runs through `~/.agents/bin/gpu-lock`. Set
`NEWTOPO_CONFIG_DIR=<dir>` to keep prefs/keymap/layout/autosaves out of the
user's config folder (tests and agents should always do this).

`--shot` drives the real `App::frame` against an offscreen `egui_wgpu`
renderer with the viewport paint callback installed, so screenshots show
exactly what the window shows (no window, no user settings). `uitest.rs` drives
the UI with synthetic keyboard/mouse events (no GPU) and checks state: mode
keys, palette, click/Shift/Ctrl selection, box and lasso,
Esc precedence, loops and double-press, middle-drag orbit, and that every
command degrades gracefully with no scene.

## Renderer (`newtopo-render`)

- One `gpu::Renderer` (pipelines + uniforms + offscreen MSAA×4 target) used
  by both the egui paint callback (`egui_viewport`, feature `egui`) and
  `Headless`. The callback renders into the offscreen target in `prepare` and
  blits it into egui's pass in `paint` (gamma-correct for both sRGB and
  non-sRGB swapchains). Colour target is `Rgba8UnormSrgb`; colours in a
  `RenderScene` are sRGB with straight alpha.
- Lines are instanced screen-space quads (width in logical px, AA feather,
  optional dashes); dots are instanced discs with a dark rim. Overlays get a
  depth bias by moving view-space points towards the eye (perspective: scale
  towards the eye so the screen position doesn't change; ortho: shift in z).
  Lines are clipped against the near plane in the vertex shader.
- Layers are uploaded only when their revision changes; revisions come from
  `egui_viewport::next_revision()` (process-unique, so a shared GPU renderer
  never shows stale content).
- Picking is CPU-only for now (`pick.rs`): BVH ray cast over display
  triangles → (body, face, barycentrics, point); screen-space nearest
  edge/vertex with an occlusion test against the BVH. SPEC §5.2 asks for a GPU
  id buffer refined on the CPU; the CPU path answers the same questions and a
  GPU id pass can replace the first-hit ray cast later without API changes.
- `core_scene::render_core_scene_to_png(scene, view, display, up, size, path)`
  is the one-call helper for `newtopo-cli render` (normal or preview mode,
  named views, auto-framing).
- `synth.rs` is an analytic sample (rounded plate with a filleted, chamfered
  boss, plus a torus) with display tessellation, CAD edges, generated lines and
  a coarse quad "output mesh". It powers the sample model, tests and
  screenshots while the engine is not available.
- Matrices: own `look_at_rh` / `perspective_rh` / `orthographic_rh` (depth
  0..1) because glam 0.34 moved them; covered by projection/ray round-trip
  tests.

## App decisions (SPEC gaps)

1. **Engine guard.** Every `Scene` call on the UI thread goes through
   `docstate::guard` (`catch_unwind`), so `todo!()` stubs show a toast
   instead of aborting. Ops run on a fork in `compute.rs` (decision 33): a
   panic there drops the fork, so the document stays as it was.
2. **Kernel**: `docstate::make_kernel()` = `newtopo_kernel::default_kernel()`.
   Without the `occt` feature, import shows "This build has no CAD import".
   **Kernel calls take the kernel's body handle** (`scene.ctx(body).kbody`),
   not the document's `BodyId`: they differ (the kernel numbers bodies per
   process). `AppState::kbody()` maps them.
3. **Face mode selects CAD faces**; ops get every patch of each selected face
   from `Scene::patches` (so split faces work). Picking a single patch of a
   split face needs a UV-containment query (see API requests).
4. **Selection is app-side** and not an undo step (SPEC §4.7 says it should
   be by default; the preference exists but has no effect yet).
5. **Box = left-drag, lasso = right-drag** in every navigation preset
   (Maya's Alt+right zoom still wins because navigation is checked first).
6. **Navigation presets**: Blender (MMB orbit, Shift+MMB pan, Ctrl+MMB zoom),
   Maya (Alt+LMB orbit, Alt/plain MMB pan, Alt+RMB zoom), 3ds Max (Alt+MMB
   orbit, MMB pan, Ctrl+Alt+MMB zoom). Wheel zooms towards the cursor. Plain
   wheel always zooms; Shift/Ctrl+wheel go to an active segment tool.
7. **`IsoDir::U` = the line of constant u** (confirmed in the engine);
   `Op::Iso` takes `value` and `seed` normalised to the face's parameter range
   (0..1). The app normalises the projected uv with `SurfaceInfo::u_range` /
   `v_range`.
8. **Iso preview** comes from `Scene::iso_preview` (through mode included),
   computed off the UI thread (decision 33).
9. **Wheel coalescing** (SPEC §4.7, 400 ms): `Scene::apply_coalesced` per
   tick; the frame loop calls `end_coalesce` after 400 ms without ticks.
   Multi-op actions (collapse of several edges, batch rename, Slice on several
   objects, removing edges on several bodies) are grouped the same way
   (`begin_coalesce` … `end_coalesce`) so each is one undo step.
10. **Double-press bindings** run the single command on the first press; on
    the second press the selection from before the first press is restored
    and the double command runs (so `L L` gives every other edge of the loop,
    not of the already-selected loop).
11. **Delete on CAD edges**: first press arms (toast, warning tint), second
    within 1 s opens the confirmation; confirmed → `RemoveCadEdge {confirmed:
    true}`. With several CAD edges selected only the first is removed per
    confirmation.
12. **Hide (H)** is view-only (not saved, not undoable). The outliner eye uses
    `Op::SetBodyVisible`. Layer eye/lock and object lock are app-side until
    ops exist.
13. **Layer create/rename/delete and drag-between-layers** work on the sample
    model; on a real scene they toast "not available yet" (no ops).
14. **Statistics always describe the output mesh** (preview or not); the
    quad/tri/n-gon bar is extra.
15. **Autosave** writes `<scene>.ntopo.autosave` (or
    `<data>/untitled.ntopo.autosave`) every N minutes when dirty, via
    `Scene::save` to the autosave path. The app tracks "dirty" itself
    (revision counter) because `Scene::save` may reset `is_modified`. On start,
    autosaves newer than their scene (from the recent list) are offered for
    recovery. Exit removes the current autosave only when nothing is unsaved;
    closing the window with unsaved work asks Save / Discard / Cancel first.
    Unreadable settings files are kept as `*.json.bak` instead of being
    overwritten with defaults.
16. **Import** runs `run_import` on a worker thread with a progress bar and
    cancel (cancel flag returned from the progress callback). Files with more
    than one body open the import list (Keep/Exclude/Replace, search,
    multi-select, all/none, apply choice to selected rows). Replace imports as
    new with a toast until the engine supports it.
17. **Export** clones the output meshes and runs `core::export::export` on a
    worker thread; unit conversion = scene units → chosen units folded into
    `scale`. Lists fan-fallback polygons and the n-gon note when auto-fill is
    off.
18. **Batch rename** runs on `core::rename` (`preview` for the live list,
    regex and match-case options). Apply is one undo step (grouped
    `Op::RenameBody`s).
19. **Bridge panel** runs on `core::bridge`: `probe` every 3 s on a
    background thread while the panel is open (never blocks the UI), `send_with`
    on a worker thread (scale = scene units → metres, keep-both option), host
    renames reported in a toast. Token from `bridge::generate_token`.
20. **UV panel** shows the options from SPEC §9.2 and a "coming soon" note.
21. **Themes**: `assets/themes/graphite-dark.json` and `paper-light.json`,
    designed for this app (mint accent on graphite; deep green accent on paper).
    Users can drop more theme JSONs into `<config>/themes/`. Overlay colours
    default to the theme's and can be overridden per colour in Preferences.
22. **Fonts**: Noto Sans Regular/Medium vendored in `assets/fonts` (SIL OFL
    1.1, licence alongside). Monospace stays egui's Hack.
23. **Icons** are drawn with the egui painter in `icons.rs` (no icon font, no
    third-party art). The app icon is the existing `assets/icon.svg`
    rasterised once to `assets/icon.png` (`rsvg-convert -w 256`); the in-app
    mark is a separate painter-drawn logo. Unify them when the product name
    and brand are decided.
24. **Default keymap** is SPEC §5.8 exactly; extra commands use free combos
    (Ctrl+N/O/S/Shift+S/Shift+I/E/Q, Ctrl+A select all, Alt+A select none,
    Ctrl+F outliner search, Ctrl+\\ hide panels). A test asserts there are no
    conflicts.
25. **Layout persistence**: `<config>/layout.json` (egui_dock `DockState`
    with serde), `prefs.json`, `keymap.json` (overrides only).
27. **Connect arrows** on real scenes come from `PatchInfo::bend` (A along
    ∂u for OneU/Two/Radial, ∂v for OneV; B along ∂v for Two), evaluated at the
    display-mesh vertex nearest each face's centroid (projected to exact uv).
28. **Loops and rings** on real scenes use `core::select::Adjacency`
    (+ `editable_only`); the sample model keeps the app's own walker.
29. **Delete** sends one `Op::RemoveEdges` per body (one `RemoveEdge` when a
    single edge is selected).
30. **Launch**: the first free argument is a `.ntopo` or CAD file (file
    associations, `Exec=newtopo %f`, Windows `"%1"`); `file://` URLs are
    decoded, relative paths made absolute, macOS `-psn_…` ignored. The import
    helper is looked up next to the *canonical* executable (through
    `/usr/bin` symlinks, AppImage, `.app/Contents/MacOS`, Windows install
    dir), then next to the invoked path, then the kernel's own search.
    macOS "open document" Apple Events (double-click in Finder while running)
    are not handled yet.
31. **Windows icon**: `crates/app/build.rs` embeds `packaging/icons/newtopo.ico`
    through `embed-resource` (a `cfg(windows)` build-dependency, resource
    script `crates/app/newtopo.rc`); a missing resource compiler only warns.
    Not built on Windows from here — please check it in Windows CI.
33. **Long computations** (SPEC §5.12, `compute.rs`). `Scene` is `Send`;
    `Scene::fork` shares the document, history, per-body kernel data
    (`Arc<BodyCache>`, which unloads its kernel body when the last fork
    drops it) and evaluations, and copies the eval caches (their entries
    are `Arc`s). `AppState::start_compute(label, job, done)` runs
    `job(&mut fork)` on a `compute` thread inside `core::cancel::run`;
    `done` gets `Ok((fork, value))` and decides what to keep (ops, undo,
    redo, discard: `DocState::adopt(fork, true)`, where `true` bumps the
    revision so the view caches rebuild; refusals drop it). Cancel sets
    the flag and calls `done(Err(Cancelled))` at once without waiting: the
    open scene was never touched. `core::cancel::check()` unwinds with a
    `Cancelled` payload via `resume_unwind`, so the panic hook (and the
    crash file) never sees a cancel; `guard`-style catches must pass it on
    (`cancel::resume_if_cancel`). Op jobs end with
    `scene.prepare_output()`, so the view rebuild after `adopt` evaluates
    nothing. Callers that need an op's outcome use `apply_then` /
    `apply_group_then`; `apply` still returns it when the computation
    finished inside the call (`Compute::sync`, on in `--shot` runs and the
    UI tests). The hovered iso line is a `ViewJob` (dropped, and so
    cancelled, when the pointer moves on) built from
    `Scene::iso_preview_job`, which holds the body's data instead of the
    scene. Tests hold a worker with
    `Compute::test_hold`.
    The UI thread asks one question before any kernel call or evaluation:
    `Compute::kernel_free()` (no computation running or stopping, no Iso
    view worker alive); passive readers wait (`may_evaluate`, view and
    mesh rebuilds, hover previews, autosave, held import, report scene
    copy), commands that need the kernel refuse
    (`refuse_unless_kernel_free`). Mesh tools with values store and
    validate on the worker's fork (`Store::Done`), then the fork is
    adopted.
32. **Check output mesh** (Edit menu / palette) runs `Scene::validate_all`
    and toasts the problem kinds; History tooltips show `dormant_reasons`.
34. **What a frame reads is cached per document snapshot.** A document
    behind an `Arc` never changes, so a cache that holds the snapshot it was
    read from (`docstate::DocOf`, compared by pointer) is valid exactly while
    that snapshot is current. The Statistics totals, the dormant count and
    the dormant reasons are read once per snapshot; the selection numbers
    once per view rebuild (`vd_rev`), mode and selection. The compare view's
    "before" half is keyed on the snapshot the preview started from (an
    import into a preview makes a new one), not on the revision. A component
    mode switch only adds or drops the vertex dots
    (`ViewData::set_vertex_dots`). In the core, `Scene` keeps fingerprints
    per current document the same way, and the validation gate's problem
    count next to the evaluation it describes; debug builds check both
    against a fresh computation on every reuse.
26. (Superseded in round 3: copy/paste and Tab flip are wired.) **Copy/paste rules** (Ctrl+C/V) and **Connect Tab flip** used to toast "not
    available yet" (no ops).

## API requests (engine facade)

Round 3 wired everything that was open:

| Was | Now |
| --- | --- |
| grouped ops via `begin/end_coalesce` | `Scene::apply_all` (one step, all or nothing); a refusal that needs confirmation re-applies the whole group with `confirmed: true` |
| arrows from `PatchInfo::bend` + kernel sampling | `Scene::bend_info` (A/B arrows at the engine's points, flipped handled by the engine) |
| iso preview by kernel sampling, no through | `Scene::iso_preview` (through mode included; refreshed on Tab/A) |
| `Op::FlipConnect` missing | Tab in Connect flips every patch of the hovered face |
| History couldn't delete edits | right-click an edit → `Op::DeleteEdit` |
| layer/lock overrides in the app | `SetLayerVisible`, `SetLayerLocked`, `SetBodyLocked`, `CreateLayer` (then rename in place), `DeleteLayer`, `RenameLayer`, `MoveBodyToLayer` (drag in the outliner), `SetActiveLayer` (layer context menu) |
| Ctrl+C/V toasts | `Scene::copy_rules` → app clipboard → `Op::PasteRules { clipboard, targets }` on the selected objects |
| Replace imported as new | `replace_body_with_report`; the import list defaults to Replace for same-named objects; the report lists matched/unmatched faces and kept/dropped rules |
| autosave via `save` | `Scene::save_copy` |
| camera never written | `Scene::set_camera` before every save and autosave |
| no linked tint | `link_set` / `symmetry_partners` tint the faces that follow the selection (linked colour) when Link / Symmetry is on |

Loops, rings and face strips call `select::Adjacency` on the cached output
mesh — the same walk `Scene::edge_loop/edge_ring/face_strip` wrap — so they
work from `&self`. Kernel calls still go through `ctx(body).kbody` (now equal
to the document id; kept as the explicit mapping).

Still missing (nothing blocks):

1. A per-patch "direction disagrees with selected neighbours" flag for the
   Connect warning tint (SPEC §6.2); `BendInfo` has none.
2. `patch_at(body, face, uv)` to pick one piece of a split face (face mode
   still selects whole faces and applies to all their patches).
3. Link/symmetry don't add partners to the *selection* (they are tinted;
   the engine applies rules to them anyway) — a UI choice, easy to change.
4. Selection stays UI state (`Op::SetSelection` deliberately skipped).

## Engine notes from the round-3 run

`newtopo --shot <dir> --models <dir>` additionally checks: Link on
plate_holes (Connect A=8 on one hole wall → 128 lines on all 16 walls, 15
partners tinted), FlipConnect, layer create/move/hide then undo, copy/paste
from "Post left" to "Post right" of the assembly (12 = 12 generated edges),
and re-importing the assembly with Replace (5 bodies replaced, Connect rules
kept). No engine bugs found. Cosmetic: the PasteRules message names the body
by id ("onto body 12").

## Engine notes from the round-2 run

No engine bug blocked the app. Exercised headless on the reference models
(`newtopo --shot <dir> --models <dir>`): import (single and the 5-body
assembly through the import list), Slice ×10, Connect A=8 on 16 hole walls,
Grid 4×3, Iso, Iso split, Cut, Collapse, Remove (3 edges, one step, undo),
Weld (confirmation, then a correct refusal "a face would flip against the
CAD surface"), preview, OBJ/FBX/GLB export, save → open with identical stats,
`validate_all` clean. Two things the app had wrong and now handles:
document vs kernel body ids, and normalised iso values.

## Known gaps

- GPU id-buffer picking (CPU BVH only); no "check" overlay for thin
  triangles (SPEC §7) yet.
- Linked-face tint, symmetry-mirrored selection, Connect warning tint and
  arrows on real scenes wait for API requests 5–6.
- Record ops (SPEC §10) is not wired in the UI.
- The import list shows names/layers only (no per-object face counts until
  the helper reports them).
- `cargo clippy -D warnings` on the whole workspace currently fails in
  `crates/core` (scaffold: `doc_lazy_continuation` in `doc.rs`,
  `manual_non_exhaustive` in `scene.rs`); the app and render crates are clean
  with `--no-deps`.

## Provenance (rows to merge into docs/PROVENANCE.md)

Kept here to avoid merge conflicts with the other workers; the lead can move
them.

| Area | Source |
| --- | --- |
| Ray–triangle test (`render/pick.rs`) | Möller & Trumbore, "Fast, Minimum Storage Ray/Triangle Intersection", JGT 1997 |
| Picking BVH (median split on the longest centroid axis), slab ray–box test | Textbook technique (Kay & Kajiya 1986 slabs); own implementation |
| Screen-space-width lines, near-plane clipping in the vertex shader, depth bias by scaling view-space points towards the eye | Own design |
| Polygon triangulation for preview (Newell normal + ear clipping) | Newell's method (Sutherland et al. 1974); ear clipping (Meisters 1975); own implementation |
| Orbit camera, framing, projection matrices (depth 0..1) | Standard formulas; own implementation |
| Edge loop / ring / face strip walks over the output mesh | Own design from SPEC §6.14 |
| Fuzzy command matching (subsequence with word-start and run bonuses) | Own design |
| Themes, icons, logo, colours, wording | Own design (no third-party art); fonts: Noto Sans (SIL OFL 1.1) |
