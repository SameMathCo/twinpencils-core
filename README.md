# TwinPencils Core

Deterministic Rust financial calculation engine compiling from a single core crate (`crates/twinpencils-core`) to native Rust libraries, WebAssembly (`crates/twinpencils-wasm`), and a native CLI (`crates/twinpencils-cli`), paired with versioned JSON wire contracts, golden conformance fixtures, and Tier-1 formal verification specifications.

## Repository Contents (Public Core Only)

- `crates/twinpencils-core/` — 14-module Rust math engine (`serde` + `serde_json` only; exact `i128` + `BigUint` arithmetic for schedules/accruals/roundings, 7 day-count conventions including period-anchored `ACTUAL_ACTUAL_ICMA`, 12 rounding modes, payment timing, DSI with billing-period rounding & 3-view re-amortization, fee ledger + phantom-interest audit, full loan servicing with dated fees/changes/onboarding/payoff letters/batch, Regulation Z Appendix J dated TILA APR, daily-interest verification & root-cause forensics, runtime 7-invariant self-consistency checks, offline `#[cfg(kani)]` harnesses)
- `crates/twinpencils-wasm/` — `wasm-bindgen` bindings exporting 24 deterministic JSON-boundary functions
- `crates/twinpencils-cli/` — native CLI (`conformance`, `eval-log`, `calculate`, `benchmark`)
- `packages/twinpencils-core/` — zero-dependency ESM + TypeScript npm package wrapper (`index.mjs`, `index.d.ts`, `package.json`) around compiled `twinpencils-wasm` artifacts
- `packages/specs/` — zero-dependency npm specifications & conformance package manifest (`package.json`, `README.md`, `llms.txt`) staged from root `contracts/`, `products/`, `reference-data/`, and `conformance/` via `scripts/stage-npm-packages.mjs`
- `scripts/ci/` & `ci/` — zero-dependency Node 20+ packaging/conformance/link/binary-path verification scripts and isolated CI-only schema/TypeScript check manifests (excluded from published `.crate` and `.tgz` archives)
- `contracts/`, `products/fixed-installment/v1/`, `reference-data/installments/v1/`, `conformance/` — versioned JSON contracts, 51 golden vectors, and zero-dependency Node.js conformance comparator
- `proofs/verus/` — Standalone Verus Z3 reference specification (`loan_invariants.rs`, manual/offline, not compiled against `crates/twinpencils-core` and not run in CI)
- `docs/` — Plain-text mathematical specification (`CALCULATION_SPEC.md`) and AI-readable guidance (`llms.txt`, `llms-full.txt`, `LLM_INSTRUCTIONS.md`, `INTEGRATION_GUIDE.md`)

## Build & Verify

```sh
cargo test --workspace
RUSTFLAGS="--remap-path-prefix=$HOME=/home-redacted --remap-path-prefix=$PWD=/src --remap-path-prefix=$HOME/.cargo/registry/src=/cargo-registry" \
  cargo build --release -p twinpencils-cli
./target/release/twinpencils-cli conformance
node --test conformance/comparator.test.mjs conformance/references.test.mjs conformance/schema-refs.test.mjs
node scripts/stage-npm-packages.mjs --wasm-dir /path/to/wasm-pack-pkg
```

## License & Notices

- **License:** [Apache License, Version 2.0](./LICENSE) (`SPDX: Apache-2.0`), subject to all license terms, redistribution conditions (Section 4), trademark exclusions (Section 6), and warranty/liability disclaimers (Sections 7–8).
- **Attribution & Scope:** See [`NOTICE`](./NOTICE) and [`THIRD_PARTY_NOTICES.md`](./THIRD_PARTY_NOTICES.md).
- **Contributing:** See [`CONTRIBUTING.md`](./CONTRIBUTING.md) (Apache-2.0 Inbound = Outbound; no separate CLA).
- **Important limits:** Software is provided **"AS IS"** without warranty and does not constitute legal advice or third-party financial/regulatory certification.

## Numeric Bounds & Fail-Closed Arithmetic

- **Monetary input cap (`MAX_MONETARY_CENTS`):** General calculators accept integer cents up to `100_000_000_000_000` (`$1,000,000,000,000.00` = `$1T`) and fail closed on larger, negative (where disallowed), or overflowing inputs. Strict versioned contracts (`fixed-monthly.v1`, `transaction-log.v1`, `fee-ledger.v1`) retain their narrower contract bounds.
- **Rust API safety:** Checked `i128`/`i64` arithmetic fails closed with `Err(...)` (or `POLICY_BLOCKED` for `compare_fee_ledger`) even in downstream crates built with `overflow-checks = false`; legacy non-`Result` Rust helpers panic rather than silently wrap. Prefer `try_build_fixed_monthly_schedule`, `try_level_payment_cents`, `try_interest_cents_for_interval`, and `try_dashboard_totals` for fallible calls.
- **WASM & JS precision note:** All scalar WASM numeric inputs reject `NaN`, `±Infinity`, fractional floats, and out-of-range integers (no silent WebIDL `ToUint32` wrap or `.round()` coercion). Floating-point (`f64`) is used for TILA APR solving and for estimating periodic level payments on non-monthly frequencies (`SEMI_MONTHLY`, `BI_WEEKLY`, `WEEKLY`) and balloon interest portions (which can differ by 1–3 cents only at multi-billion-dollar principals above `$10B`). In JS, standard `JSON.parse` loses integer precision above `Number.MAX_SAFE_INTEGER` (`2^53 - 1 = 9,007,199,254,740,991`); micro-cent outputs (`perDiemMicroCents`, `exactInterestMicroCents`) and extreme high-APR multi-decade totals can exceed `2^53 - 1` for very large principals (e.g. `perDiemMicroCents` above `~$3.24B` at `100,000` bps or `~$32.4B` at `10,000` bps). Use raw `./wasm` JSON + `BigInt` parsing if exact JS integers above `2^53 - 1` are needed.
