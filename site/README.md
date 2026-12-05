# newtopo marketing site

A single static page: `index.html`, `styles.css`, `main.js` and `assets/`.
There is no framework or dependency install. It is deployed to GitHub Pages by
`.github/workflows/pages.yml` on every push to `main` that touches `site/`
or `tools/site-release.cjs`, when a stable release is published or a prerelease
is promoted to stable, or by running the workflow by hand on `main`.
Deployment fills release metadata into the static HTML.
The page lives under a project subpath
(`https://silasvogt.github.io/newtopo/`), so keep every URL relative.

One-time repo setup: Settings > Pages > Build and deployment > Source:
**GitHub Actions**.

## Preview locally

```sh
python3 -m http.server --bind 127.0.0.1 8765 -d site
# open http://127.0.0.1:8765/
```

Any static server works. Check both colour schemes (the page and the art follow
`prefers-color-scheme`) and reduced motion (DevTools > Rendering).

## Layout of the page

| Section | Anchor | What it shows |
| --- | --- | --- |
| Hero | `#top` | One-line pitch, Download and How it works |
| Before / after | `#why` | Drag slider: tessellated export vs newtopo output |
| Core loop | `#loop` | Import, add lines, auto-fill, preview and export (sticky stage on desktop) |
| Rules | `#rules` | Interactive torus: Connect A and B counts regenerate the lines |
| Tools | `#tools` | Bento of Connect, Surface Grid, Slice, Iso, Cut, clean-up, Link and Symmetry |
| Export | `#export` | FBX, OBJ, glTF and the Blender bridge |
| CLI | `#cli` | `newtopo-cli` commands |
| Download | `#download` | One card per OS, alternate package formats, source link, system requirements |

`main.js` is progressive enhancement only: slider, the sticky loop stage, OS
detection for the download cards, the torus demo
and the bridge animation.
Without JavaScript every section still reads correctly.

## Release version and downloads

Do not bump the website during a release. Before uploading the Pages artifact,
the deploy job checks out `main` and runs
`gh api repos/SilasVogt/newtopo/releases/latest` with its `GITHUB_TOKEN`
(`contents: read`). GitHub's latest endpoint excludes drafts and prereleases.
`tools/site-release.cjs` validates the JSON and writes the `vMAJOR.MINOR.PATCH`
tag's version and six asset URLs into `site/index.html` for that deployment.
The browser makes no release-data request and the generated HTML works without
JavaScript.

Uploaded asset filenames must match `newtopo-<version>-<suffix>` exactly:
Windows `windows-x64-setup.exe` / `windows-x64.zip`, macOS `macos-arm64.dmg`, Linux
`linux-x86_64.AppImage` / `linux-amd64.deb` / `linux-x86_64.tar.gz`.
The cards link to the installer, DMG and AppImage; alternate formats have
their own links. Only the exact corresponding
`https://github.com/SilasVogt/newtopo/releases/download/<tag>/<filename>` URL is
accepted, and inserted values are HTML-escaped. Update the suffixes if packaging
names or architectures change.

The committed HTML has no version number and every package link points to
`https://github.com/SilasVogt/newtopo/releases/latest`. That fallback stays
in the deployed HTML if the lookup fails, returns malformed data, or finds no
supported stable release. Missing or invalid assets retain their individual
fallbacks while other packages and the version label update. These cases log
warnings and do not fail deployment. Each render resets the version and every
asset link to their fallbacks before filling, so rerunning on generated HTML
cannot retain stale release metadata. Generated HTML is never committed.

`release.yml` creates a **draft** with `GITHUB_TOKEN`; that does not update the
site. Publish the reviewed draft through GitHub's UI or with
`gh release edit vX.Y.Z --draft=false --repo SilasVogt/newtopo` using a user's
token. `release: released` fires when a stable release is published or a
prerelease is promoted to stable. Publishing a prerelease does not fire it.

Release events run on tag refs, which the repository's `github-pages`
environment rejects because it permits only the `main` branch. A separate
release-only job, with no environment and only `actions: write`, runs
`gh workflow run pages.yml --ref main`. The dispatched run deploys from `main`
with `contents: read`, `pages: write` and `id-token: write`. The deploy job only
accepts push or workflow_dispatch runs whose ref is `refs/heads/main`.
No environment policy changes are needed.

GitHub suppresses release-triggered workflows when publication uses
`GITHUB_TOKEN`, but explicitly allows `workflow_dispatch` events from that
token to start workflows. If publication used `GITHUB_TOKEN`, or the release
tag predates the trigger change, dispatch Pages explicitly:

```sh
gh workflow run pages.yml --ref main --repo SilasVogt/newtopo
```

Merge the trigger change before tagging the next release. See GitHub's
[release activity definitions](https://docs.github.com/en/webhooks/webhook-events-and-payloads#release),
[release event refs](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#release)
and [workflow trigger token rules](https://docs.github.com/en/actions/how-tos/writing-workflows/choosing-when-your-workflow-runs/triggering-a-workflow#triggering-a-workflow-from-a-workflow).

To inspect generated HTML locally without changing the committed fallback:

```sh
gh api repos/SilasVogt/newtopo/releases/latest > /tmp/newtopo-release.json
cp site/index.html /tmp/newtopo-index.html
node tools/site-release.cjs /tmp/newtopo-index.html /tmp/newtopo-release.json
```

Run the dependency-free release/fallback regression checks with Node.js
(CI runs these too):

```sh
node --check site/main.js
node --check tools/site-release.cjs
node --test tools/site-release.test.cjs
```

## Swapping in real screenshots

Every illustration sits in a screenshot slot: an element with
`data-shot="<slot>"` and an HTML comment `<!-- SCREENSHOT: <slot>. ... -->`
that says what the capture should show and its size. To replace one:

1. Save the capture as `site/assets/screens/<slot>.png` (or `.webp`), at 2x the
   displayed size given in the comment. Keep the same aspect ratio as the
   current art so nothing shifts.
2. In `index.html`, change that slot's `<img src>` to `assets/screens/<slot>.png`,
   update `width`/`height` to the real pixel size, and rewrite the `alt` text to
   describe the screenshot.
3. Screenshots are a single image for both colour schemes. If you want a light
   variant, wrap the `<img>` in a `<picture>` with
   `<source media="(prefers-color-scheme: light)" srcset="assets/screens/<slot>-light.png">`.

| Slot | Where | Current art |
| --- | --- | --- |
| `hero-viewport` | Hero | `assets/art/hero-part.svg` |
| `compare-before` | Before / after, left side | `assets/art/compare-soup.svg` |
| `compare-after` | Before / after, right side (same camera as before) | `assets/art/compare-quads.svg` |
| `loop-import` | Core loop step 1 | `assets/art/loop-import.svg` |
| `loop-lines` | Core loop step 2 | `assets/art/loop-lines.svg` |
| `loop-fill` | Core loop step 3 | `assets/art/loop-fill.svg` |
| `loop-preview` | Core loop step 4 | `assets/art/loop-preview.svg` |
| `tool-connect` | Tools: Connect | `assets/art/tool-connect.svg` |
| `tool-grid` | Tools: Surface Grid | `assets/art/tool-grid.svg` |
| `tool-slice` | Tools: Slice | `assets/art/tool-slice.svg` |
| `tool-iso` | Tools: Iso | `assets/art/tool-iso.svg` |
| `tool-cut` | Tools: Cut | `assets/art/tool-cut.svg` |
| `tool-cleanup` | Tools: remove, collapse, weld | `assets/art/tool-cleanup.svg` |
| `tool-link` | Tools: Link and Symmetry | `assets/art/tool-link.svg` |
| `bridge-blender` | Export: Blender bridge | HTML diagram inside the figure; replace the `.bridge__diagram` div with an `<img>` |

The core-loop images are copied into the sticky desktop stage by `main.js`, so
swapping the `<img>` inside each step is enough.

## Regenerating the art

The SVGs in `assets/art/` are generated, not hand-drawn: a small orthographic
renderer projects the exact parametric surfaces of an invented demo part.

```sh
python3 tools/site-art/gen_art.py      # writes site/assets/art/*.svg
```

Each SVG carries its own light and dark palette. The Open Graph card
(`assets/og.png`, 1200x630) is rendered from `tools/site-art/og.html` with
headless Chromium in dark mode, for example:

```sh
chromium --headless --force-dark-mode --window-size=1200,630 \
  --screenshot=site/assets/og.png tools/site-art/og.html
```

## Licences

newtopo is MIT-licensed. The footer also carries the Open CASCADE Technology
notice (LGPL 2.1 with the Open CASCADE exception); keep it while the app ships
OCCT.
