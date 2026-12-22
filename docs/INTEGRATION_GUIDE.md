# SameMath / TwinPencils Core — Integration Guide

> Licensed under the **Apache License, Version 2.0** (`SPDX: Apache-2.0`; subject to license conditions, `NOTICE`/`THIRD_PARTY_NOTICES.md` preservation, trademark exclusion, and "AS IS" warranty disclaimer — does not constitute legal advice or third-party financial/regulatory certification).

---

## Architecture Overview

All TwinPencils Core distributions compile from a single deterministic Rust crate (`crates/twinpencils-core`) so browser, server, worker, and batch CLI calculations stay bit-identical:

```
crates/twinpencils-core (Rust, exact i128 + BigUint, deps: serde + serde_json)
  ├── crates.io:   twinpencils-core (native Rust library)
  ├── npm / JSR:   @samemathco/twinpencils-core (via crates/twinpencils-wasm, ~206 KiB gzipped)
  ├── CLI release: twinpencils-cli (native binary for conformance, eval-log, calculate, benchmark)
  └── Planned:     PyPI (PyO3/maturin), WASI Component (WIT), Go (wazero), Java (Chicory), .NET, MCP
```

---

## Rust (`twinpencils-core`)

Add `twinpencils-core` as a Cargo dependency (or path dependency within a workspace):

```toml
[dependencies]
twinpencils-core = "0.1"
```

```rust
use twinpencils_core::calendar::{calculate_payoff_quote, DayCountConvention};
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, PaymentFrequency, ServicingLoanInput,
};

fn main() -> Result<(), String> {
    let quote = calculate_payoff_quote(
        3_660_000,
        1000,
        "2024-01-01",
        "2024-02-01",
        DayCountConvention::ActualActual,
        RoundingMode::RoundHalfEven,
        2500,
    )?;
    assert_eq!(quote.accrued_interest_cents, 31_000);
    assert_eq!(quote.total_payoff_cents, 3_693_500);
    Ok(())
}
```

---

## JavaScript / TypeScript + WASM (`@samemathco/twinpencils-core`)

Zero runtime dependencies. Verified in **Node.js 24** (main thread and worker threads) and **Chrome** (main thread and module Web Workers). Targets **Node.js 20+** (`engines.node: ">=20.0.0"`) and standard WebAssembly/ESM hosts; **Node.js 20/22, Deno, Bun, and Cloudflare Workers are currently unverified** pending CI matrix runs.

### Browser / Web Worker / Bundler (Vite, Webpack, Rollup, esbuild)
```ts
import { init, evaluateServicingLoan, certifyServicingLoan } from '@samemathco/twinpencils-core';

// Initialize once at startup (loads bundled twinpencils_wasm_bg.wasm)
await init();

const report = evaluateServicingLoan({
  id: 'LOAN-001',
  name: '12-Month Fixed Installment',
  startDate: '2025-01-01',
  snapshotDate: '2025-03-01',
  principalCents: 1_000_000,
  annualRateBps: 1200,
  termMonths: 12,
  billingModel: 'AMORTIZED',
  allocationStrategy: 'FIFO',
  convention: 'THIRTY_360',
  roundingMode: 'ROUND_HALF_EVEN',
  deposits: [{ id: 'D1', effectiveDate: '2025-02-01', amountCents: 88_849 }],
});

const cert = certifyServicingLoan({
  id: 'LOAN-001',
  name: '12-Month Fixed Installment',
  startDate: '2025-01-01',
  snapshotDate: '2025-03-01',
  principalCents: 1_000_000,
  annualRateBps: 1200,
  termMonths: 12,
  billingModel: 'AMORTIZED',
  allocationStrategy: 'FIFO',
  convention: 'THIRTY_360',
  roundingMode: 'ROUND_HALF_EVEN',
  deposits: [{ id: 'D1', effectiveDate: '2025-02-01', amountCents: 88_849 }],
});
console.log(report.summary.remainingPrincipalCents, cert.status);
```

### Node.js (ESM)
```js
import { init, calculateFixedMonthly } from '@samemathco/twinpencils-core';

await init(); // Auto-reads bundled .wasm from disk in Node.js

const out = calculateFixedMonthly({
  version: 'fixed-monthly.v1',
  currency: 'USD',
  dayCount: '30E/360',
  rounding: 'HALF_EVEN',
  startDate: '2024-01-01',
  principalCents: 100_000,
  annualRateBps: 1200,
  termMonths: 3,
});
console.log(out);
```

### Cloudflare Workers / Custom WASM Loading
Pass a pre-imported `WebAssembly.Module` or `Uint8Array` directly *(note: `initSync(WebAssembly.Module)` has been verified in Node.js `worker_threads`; live Cloudflare Workers / `workerd` execution is currently unverified)*:
```ts
import wasmModule from '@samemathco/twinpencils-core/wasm/twinpencils_wasm_bg.wasm';
import { initSync, calculateLoanSchedule } from '@samemathco/twinpencils-core';

initSync(wasmModule);
const schedule = calculateLoanSchedule('2025-01-01', 1_200_000, 1200, 12);
```

---

## Specifications & Conformance (`@samemathco/specs`)

Verify any external lending engine (or your own wrapper) against all 30 golden `transaction-log.v1` fixtures and 21 `fixed-monthly.v1` vectors:

```js
import { compare } from '@samemathco/specs/comparator';
import rules from '@samemathco/specs/products/fixed-installment/v1/rules.json' with { type: 'json' };
import input from '@samemathco/specs/reference-data/installments/v1/inputs/permitted.json' with { type: 'json' };
import expected from '@samemathco/specs/reference-data/installments/v1/expected/permitted.json' with { type: 'json' };
import { init, validateTransactionLog } from '@samemathco/twinpencils-core';

await init();
const actual = validateTransactionLog(input, rules);
const verdict = compare(expected, actual);
// verdict.verdict === 'MATCH' && verdict.differences.length === 0
```

---

## Native CLI (`twinpencils-cli`)

```sh
# Calculate a deterministic schedule to JSON stdout
twinpencils-cli calculate 2025-01-01 1200000 1200 12

# Evaluate one transaction-log.v1 file against a rules catalog
twinpencils-cli eval-log ./input.json ./rules.json

# Verify all 30 golden installment fixtures + 21 fixed-monthly vectors
twinpencils-cli conformance /path/to/spec-root

# Native batch portfolio verification benchmark
twinpencils-cli benchmark 10000
```

---

## Planned Language Bindings (Not Yet Implemented in Source)

The following bindings do **not** exist in the repository yet and require thin FFI/WASI wrapper crates around `crates/twinpencils-core` (zero math duplication):

1. **Python (`PyPI` — e.g. `samemath-twinpencils`):** Build `crates/twinpencils-py` using `PyO3` + `maturin` shipping prebuilt `abi3` wheels (`manylinux`, macOS universal2/arm64, Windows x64) + typed `.pyi` stubs. Highest priority for Python AI agent frameworks and capital-markets tape audits.
2. **WebAssembly Component Model (`WASI` / WIT):** Build `crates/twinpencils-wasi` exposing a WIT interface; enables zero-CGo / zero-JNI consumption across Go (`wazero`), Java (`Chicory`), .NET (`Wasmtime`), and Python (`wasmtime-py`).
3. **C ABI (`crates/twinpencils-ffi` + `cbindgen`):** `libtwinpencils.{so,dylib,dll}` + `twinpencils.h` with JSON-in/JSON-out + `twinpencils_free_string`, enabling native FFI for C/C++, C#/.NET (P/Invoke), Java (JNI/FFM), Ruby, PHP, and Swift.
4. **Model Context Protocol (`@samemathco/twinpencils-mcp`):** Thin stdio MCP server exposing the 20 core functions as strict JSON-Schema tools for AI assistants.
