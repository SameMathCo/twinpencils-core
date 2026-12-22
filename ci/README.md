# CI Verification Harnesses (Isolated from Published Packages)

These manifests keep CI-only dev tools strictly isolated from `packages/twinpencils-core` and `packages/specs` (both of which remain zero-dependency).

- [`schema-check/package.json`](./schema-check/package.json) — Ajv 8 + `ajv-formats` for running `conformance/schema.test.cjs` in CI (`npm ci --ignore-scripts`).
- [`ts-check/package.json`](./ts-check/package.json) — TypeScript `5.6.2` + `tsconfig.node16.json`, `tsconfig.bundler.json`, and `consumer-check.ts` for strict `.d.ts` verification in CI (`npm ci --ignore-scripts`).

## CI Setup Status

- `ci/schema-check/package-lock.json` (Ajv `8.17.1` + `ajv-formats` `3.0.1`) and `ci/ts-check/package-lock.json` (TypeScript `5.6.2`) are committed for reproducible `npm ci --ignore-scripts` runs.
- `.github/workflows/ci-verify.yml` pins every third-party GitHub Action (`actions/checkout`, `dtolnay/rust-toolchain`, `actions/setup-node`, `actions/upload-artifact`, `actions/download-artifact`) to verified 40-character commit SHAs.
