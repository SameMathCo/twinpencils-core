# Standalone Conformance Kit

Compare supplied synthetic JSON results against the worked expectations in [`reference-data/installments/v1`](../reference-data/installments/v1/README.md). The comparator and CLI use Node.js 20+ built-ins only and have zero runtime dependencies.

## Compare one result file

```sh
node conformance/compare.mjs permitted reference-data/installments/v1/expected/permitted.json
node conformance/compare.mjs permitted reference-data/installments/v1/reports/stale-interest.json
node conformance/compare.mjs prohibited reference-data/installments/v1/reports/ignored-prohibition.json
node conformance/compare.mjs repeated-change reference-data/installments/v1/reports/wrong-rejection.json
```

Exit code `0` means `MATCH`. Exit code `1` means `MISMATCH`, with structured differences showing expected and actual values. Exit code `2` means usage, file, case-ID, JSON or reference error.

## Compare a directory of results

```sh
node conformance/compare.mjs --all reference-data/installments/v1/expected
```

Each case in `reference-data/installments/v1/inputs` requires a matching `<case>.json` file in the directory. Extra JSON files in the directory are flagged; unknown or malformed results fail.

## Produce results with Rust `twinpencils-cli` or WASM (`@samemathco/twinpencils-core`)

The native Rust CLI (`twinpencils-cli`, sharing `twinpencils-core` with WebAssembly) verifies all 30 golden installment fixtures plus 21 `fixed-monthly.v1` contract vectors natively:

```sh
# Build native Rust CLI
cargo build --release -p twinpencils-cli

# Verify all 30 golden installment fixtures + 21 fixed-monthly contract vectors natively
./target/release/twinpencils-cli conformance

# Evaluate a single transaction-log.v1 file to stdout
./target/release/twinpencils-cli eval-log reference-data/installments/v1/inputs/permitted.json products/fixed-installment/v1/rules.json > /tmp/permitted.json
node conformance/compare.mjs permitted /tmp/permitted.json
```

## Verification Suites

```sh
# Standalone comparator & 30-case reference integrity
node --test conformance/comparator.test.mjs conformance/references.test.mjs

# Rust core golden parity
cargo test -p twinpencils-core
./target/release/twinpencils-cli conformance
```

> Note: Optional JSON Schema draft-7 checks (`conformance/schema.test.cjs` in the source repository) require `ajv` and `ajv-formats` installed locally and register `contracts/fixed-monthly/v1/request.schema.json` under the preserved v1 URI `https://lendpeak.invalid/contracts/fixed-monthly/v1/request.schema.json`; they are not required by the default zero-dependency conformance tests above.

## Scope and Limits

The `transaction-log.v1` conformance suite remains intentionally narrow (USD, 30E/360, fixed monthly installments, half-even cent rounding, at most one prospective rate reduction to zero). Broader servicing mechanics (6 day-count conventions, 12 rounding modes, payment timing, DSI 3-view re-amortization, fees/adjustments, TILA APR, multi-frequency/IO/balloon/collar servicing) are implemented in `twinpencils-core`. None of these synthetic checks represent third-party financial certification.
