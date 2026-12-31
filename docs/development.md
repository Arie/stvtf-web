# Development

Clone [stvtf](https://github.com/Arie/stvtf) next to this repository: `Cargo.toml` depends on it
as `../stvtf`, and nothing builds without it.

## Checks

`rust-toolchain.toml` picks the latest stable (as do CI and Docker); `rustup update` now and then.
Before pushing, run what CI runs:

```
mise run setup                     # once: the tools mise.toml pins, ESLint, Prettier and tsc, the git hooks
script/test                        # every check; -p in parallel (also `mise run test`)
script/test --fix                  # cargo +nightly fmt, ESLint fixes, Prettier, then the rest
script/test -s checks              # a section (checks, tests, audit, image); -t clippy,tsc some checks, --skip others
script/test --list                 # each check and its command
```

| check                                    | config                                                                                                                                                                               |
| ---------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| rustfmt                                  | `rustfmt.toml`; nightly rustfmt (`rustup toolchain install nightly --component rustfmt`) for its import grouping                                                                     |
| clippy                                   | `[lints]` in `Cargo.toml`; functions ≤ 60 lines (`clippy.toml`)                                                                                                                      |
| rustdoc                                  |                                                                                                                                                                                      |
| cargo-machete                            | dependencies in `Cargo.toml` that no code uses                                                                                                                                       |
| ESLint                                   | `eslint.config.mjs`: functions ≤ 60 lines, complexity ≤ 15, files ≤ 400 lines; older code over the limits in `eslint-suppressions.json` (`npx eslint app test --prune-suppressions`) |
| Prettier                                 | `.prettierrc.json`                                                                                                                                                                   |
| tsc                                      | `tsconfig.json`, strict, against `types/`                                                                                                                                            |
| shellcheck, actionlint, zizmor, hadolint | scripts, workflows (and their security), Dockerfile                                                                                                                                  |
| tests                                    | page tests, `cargo test`, browser test                                                                                                                                               |
| cargo-deny                               | `deny.toml`: advisories, licences, sources                                                                                                                                           |
| npm audit                                | advisories for the page's dev tools                                                                                                                                                  |
| image-scan                               | builds the image (Docker) and fails on a HIGH or CRITICAL vulnerability with a fix, in its Debian packages or the binary's crates (trivy)                                            |

A missing program skips its check locally and fails it in CI. Warnings fail CI.

[mise](https://mise.jdx.dev) installs the programs the checks use besides cargo's and npm's, and
Node: `mise.toml` pins each version and `mise.lock` its checksums. After a change there, `mise lock`
writes the lockfile again; `mise run lock-check` (and CI) fails when the two differ. Rust is
rustup's, from `rust-toolchain.toml`.

CI (`.github/workflows/ci.yml`) runs `script/test` on every push to `main`, every pull request,
and weekly for advisories and fixes in the image's packages. It checks out `Arie/stvtf` beside
this repository for the `../stvtf` dependency. stvtf is public, so that checkout needs no key.

CodeQL (`.github/workflows/codeql.yml`) reads `app/` and the workflows on the same occasions;
what it finds is under the repository's Security tab.

Dependabot cannot update the crates, because of the `../stvtf` path. The weekly run lists in its
summary what `cargo update` would change, and the crates with a newer release that `Cargo.toml`
does not allow. It only reports; cargo-deny fails for an advisory.

CI builds against one stvtf commit, `STVTF_REV` in `ci.yml`, not stvtf's latest: `Cargo.lock`
here lists stvtf's dependencies, so a newer stvtf with other dependencies would fail every build.
To move to a newer stvtf, push it, then in one commit here:

```
git -C ../stvtf rev-parse HEAD     # put this in STVTF_REV in .github/workflows/ci.yml
cargo check                        # updates Cargo.lock if stvtf's dependencies changed
```

Once per clone:

- `mise run setup` installs the git hooks ([hk](https://hk.jdx.dev), `hk.pkl`) in `.git/hooks`.
  Before each commit they run the quick checks (`mise run check`: `script/test` in parallel,
  without `cargo test`, the browser test, cargo-deny, npm audit and the image scan), repair
  trailing whitespace and a missing last newline in what is staged, and stop a commit with merge
  conflict markers, a file over 500 KB or a secret (betterleaks, `.betterleaks.toml`).
  `hk check --all` runs them over every file, `hk fix --all` with `script/test --fix`.
- `git config blame.ignoreRevsFile .git-blame-ignore-revs` keeps formatting commits out of blame.

## Conventions

- Numbers that decide behaviour (timings, thresholds, limits) are named constants at the top of
  their module.
- A Rust file has at most 600 lines of code (`script/sizes.mjs`, in the checks). Those past it
  are listed in `script/sizes.json` and may only shrink; `script/test -a -t sizes` lowers the list.
- Commit subjects and comments are plain sentences someone can search for: say what changed in the
  words a reader would look up, not a figure of speech.
- Colours are named in `app/css/palette.css`. Pages carry no styling (a test checks); it is in
  `app/css/`.
- `testdata/lines.jsonl` has one line of each kind the feed and chat show: Rust checks it against
  stvtf, the page's tests read it.

## Tests

```
cargo test
npm test
npm run test:browser    # after cargo build and `npx playwright-core install --only-shell chromium`
```

- `npm test` runs the page's modules in Node (`test/js/`, `test/js/setup.js` standing in for the
  browser).
- `npm run test:browser` (`test/browser/`) watches 25 s of `match.jsonl.gz` and of
  `payload.jsonl.gz` (players renamed) in headless Chromium: page, overlay, iframe and
  `<stv-map>`, each without an error. Offline, on `testdata/maps/cp_gullywash_f9.bsp` and
  `pl_upward_f12.bsp`.
- BSP tests use `testdata/maps/` (`cp_process_f12`, `cp_gullywash_f9`, `pl_upward_f12`,
  `pl_swiftwater_final1`, `mge_training_v8_beta4b`, `cp_sunshine`). A missing map skips its test,
  except with `CI` set. Download one with
  `curl -o testdata/maps/cp_process_f12.bsp https://fastdl.serveme.tf/maps/cp_process_f12.bsp`.
- Tests write only in a temporary directory, removed afterwards, also on failure.

## Layout

- Modules are `foo/mod.rs` files that only declare their parts and what they make public; code
  is in the parts, tests in files of their own.
- `src/main.rs`: `main`; `app.rs`: the app all share; `start.rs`: start-up; `housekeeping.rs`:
  what is done every so often; `src/cli.rs`: the command line; `src/log.rs`: what the server
  says of itself (`--logs`); `files.rs`: files written whole; `asking.rs`: the HTTP agent for
  other sites; `replicated.rs`: a document the home stv.tf holds for all (the cameras, who is
  who).
- `src/web/`: HTTP, on axum and tower-http. `server.rs`: `axum::serve` and the layers (CORS,
  CSRF, frames, limits, compression, tracing); `routes.rs`: the routes; `asked.rs`: our
  extractors and typed queries; `pages.rs`: the askama templates in `templates/`; `assets.rs`:
  the files embedded with rust-embed; the rest: one module per part of the site. Handlers are
  `async fn`s with extractors; their work, which blocks, runs on a blocking thread
  (`asked::answer`).
  `web/assets.rs`: served files (`/map/NAME`, `/overview/`, `/backpack/`, icons, fonts).
  `web/token.rs`: the site's tokens.
- `src/matches/`: `hub` (a match's state, feed, per-page queues), `sessions` (many matches, saved
  across deploys), `recording` (what rooms play), `live_demos` (live `.dem` files), `demostf`
  (demos.tf demos), `replay` (saved matches).
- `src/rooms/`: `room` (playback, people, drawing, relay), `registry` (open rooms, saved),
  `people`.
- `src/relays/`: `pool` (rooms as SourceTV addresses) and `daemon` (relays in their own process).
- `src/voice/`: voice from outside a match: `feed` and `hold` (held to its tick), `mumble`
  (channels the bot is wanted in), `who` (who is who, between regions), `links` (Discord to
  Steam), `ids`. Its routes: `web/voice/`.
- `src/maps/`: `cache` (geometry and overviews in `--cache`) and `bsp` (top-down geometry, on
  `/map/NAME`): `format` (lumps, LZMA), `entities` (bounds, packs, capture areas, spawns),
  `material` (floor kind from texture), `displacement`, `track` (payload), `reach` (flood fill),
  `props` (tops of static props); `drape` (strokes laid on the floors, for TF2).
- `app/`: the page, embedded in the binary (canvas, ES modules, no bundler). `build.rs` lists its
  modules and joins the stylesheet's parts.
  - `main.js` draws each frame; `stv-map.js` is `<stv-map>`; `style.css` lists `css/` in order;
    the pages are askama templates in `templates/`.
  - `core/`: `core.js` (state, options, tick clock), `stream.js` (event stream), `env.js` (own
    page or `<stv-map>`), `input.js` (keys, mouse, follow), `layers.js` (overkill settings).
  - `map/`: `view.js` (load, frame, rotate, background), `geometry.js`, `camera.js` (auto zoom);
    `players.js`, `status.js`, `projectiles.js`, `effects.js`, `buildings.js`, `spawns.js`,
    `overkill.js` draw; `events.js` turns events into effects. `map/objectives/`: `objectives.js`
    → `points.js`, `payload.js`, `modes.js`, `flags.js`.
  - `panel/`: `hud.js` (cards, scoreboard), `feed.js` (events, chat), `speakers.js` and `voice*.js`
    (the speakers list, comms).
  - `room/`: `room.js` (bar, people, drawing), `roomview.js` (shared view), `playbar.js`,
    `timeline.js`, `telestrator.js` (strokes).
  - `embed/embed.js`: talks to an embedding page.
- `types/`: stream lines and page state as `.d.ts`, for tsc only.
- `script/test`: every check. `bin/build`, `bin/deploy`, `bin/relays`: the image and the relays,
  see [deploy](deploy.md). `bin/relay-swap`: what `bin/relays` runs on a host.

## Map backgrounds

- **overview**: a picture of the map from above. Two sets, listed together at
  `/overview/overviews.json`:
  - **rendered**: [maps.tf2.lol](https://maps.tf2.lol/rendered/)'s, about 300 maps at up to 4096
    pixels, see-through around the map. Not fetched: its `rendered-large` and `world-info`
    bundles are unpacked into `rendered/` in `--cache` (`large/<map>.webp`, and `json/<map>.json`
    with the world box the image covers). Served as `/overview/<map>.large.webp`.
  - **demos.tf**: the images and bounds the [demos.tf viewer](https://demos.tf/viewer) uses
    (`maps.demos.tf`), about 50 competitive maps. Fetched once into `--cache` (default `cache/`)
    and served from there as `/overview/<map>.webp`. Misaligned bounds are corrected in
    `app/map/view.js`.

  A map without an overview of its own gets another version's (`overviewsFor` in
  `app/map/view.js`): a rendered one first, then the nearest version, and only one that covers
  the map's geometry. MGE maps only get their own.
- **map geometry**: any map, from its BSP on `fastdl.serveme.tf/maps/`. Upward faces and walls in their
  texture's colour (its reflectivity in the map; a terrain blend's second texture by its name),
  with their material (grass, dirt, concrete, metal, wood, tile, water, lava, snow), displacements at real
  height, wall outlines, the payload track. Only the reachable area: a flood fill from spawns,
  capture areas, pickups and the track, without buried and shallow water; maps without points or
  pickups (MGE, jump) draw every floor. Framed by points, pickups and nearby spawns (or the
  floors) to keep the 3D skybox out.

  The JSON: floors with kind `k` (and `d` for terrain, `g` the slope along x and y), `props` (the
  tops of solid static props, from `props.txt.gz`), `track` segments, `playable` (a mask of
  16-unit cells), `packs` (health and ammo by size), `cap_areas` (trigger bounds and point).
  Cached as `<map>.v10.json` and `<map>.v10.json.gz`.

## Backpack

`backpack/` holds item pictures (`<image_name>.webp`, 64 px high) and `items.json` (item
definition index → picture), served at `/backpack/<name>`.
