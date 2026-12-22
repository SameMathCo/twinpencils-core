# Unified Release Tool (`release-all.mjs`)

`scripts/release/release-all.mjs` runs the complete TwinPencils multi-channel release workflow under a **single executable invocation** (zero external dependencies, Node.js >= 20).

## What It Automates End-to-End

1. **Preflight & CI verification:** Confirms clean git state, required CLIs (`git`, `gh`, `cargo`, `npm`, `curl`, `tar`, `node`), exact version agreement across all three `Cargo.toml` manifests, `Cargo.lock`, and `packages/twinpencils-core/package.json`, and verifies that the target PR (or `--ci-run`) has a completed green CI run.
2. **CI-exact npm staging:** Downloads `npm-dist-artifacts` (`samemathco-twinpencils-core-<version>.tgz`) directly from the green CI run and records its SHA-256.
3. **PR merge & tagging:** Squash-merges the PR (`--delete-branch`), fast-forwards `main`, creates annotated tag `v<version>`, and pushes it to `origin`.
4. **crates.io publish & yank:** Publishes `twinpencils-core` (waiting for crates.io propagation), then `twinpencils-wasm`, then `twinpencils-cli`, and optionally yanks `--supersede <prev>` across all three crates.
5. **npm publish & deprecate:** Uses an isolated temporary `--cache` directory, publishes the exact CI-verified tarball (`--access public`), and optionally deprecates `--supersede <prev>`.
6. **Live registry verification:** Downloads the live `.crate` and `.tgz` files back from `static.crates.io` and `registry.npmjs.org`, asserts `LIVE_NPM_SHA256 === CI_NPM_SHA256` byte-for-byte, smoke-tests the live npm tarball with `scripts/ci/test-js-runtime-modes.mjs`, and generates `release-v<version>-tarballs.sha256`.
7. **GitHub Release & checksums:** Creates (or updates) GitHub Release `v<version>` with `release-v<version>-tarballs.sha256` attached.
8. **Issue updates:** Posts a resolution comment containing the exact `main` commit SHA, green CI run ID, release link, and live checksums, and closes every issue listed in `--close-issues`.

## Usage

Dry-run is the default (verifies manifests & green CI without mutating anything):

```bash
./scripts/release/release-all.mjs \
  --version 0.1.4 \
  --pr 22 \
  --supersede 0.1.3 \
  --close-issues 20,21
```

Execute the entire release in one go:

```bash
./scripts/release/release-all.mjs \
  --version 0.1.4 \
  --pr 22 \
  --supersede 0.1.3 \
  --deprecation-reason "Fixed in >=0.1.4; upgrade to @samemathco/twinpencils-core@0.1.4." \
  --notes-file release-notes.md \
  --close-issues 20,21 \
  --execute
```

Offline self-test (verifies CLI parsing and local manifest/lockfile version agreement):

```bash
./scripts/release/release-all.mjs --self-test
```
