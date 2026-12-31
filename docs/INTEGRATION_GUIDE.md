# Installing in Each Language

> Licensed under the **Apache License, Version 2.0** (`SPDX: Apache-2.0`; subject to license conditions, `NOTICE`/`THIRD_PARTY_NOTICES.md` preservation, trademark exclusion, and "AS IS" warranty disclaimer — does not constitute legal advice or third-party financial/regulatory certification).

---

## Architecture Overview

All TwinPencils Core distributions compile from a single deterministic Rust crate (`crates/twinpencils-core`) so browser, server, worker, and batch CLI calculations stay bit-identical:

```
crates/twinpencils-core (Rust, exact i128 + BigUint, deps: serde + serde_json)
  ├── crates.io:   twinpencils-core (Wave 1 live, v0.28.0 — native Rust library)
  ├── npm:         @samemathco/twinpencils-core (Wave 1 live, v0.28.0 — via crates/twinpencils-wasm, 43 WASM/JS APIs)
  ├── npm:         @samemathco/specs (Wave 1 live, v0.1.0 — draft-07 JSON Schemas, 51 conformance vectors, 43 golden servicing loans, comparator)
  ├── crates.io:   twinpencils-cli (Wave 1 live, v0.28.0 — native binary for conformance, eval-log, calculate, benchmark)
  ├── In-repo (unpublished, CI G8/G9): crates/twinpencils-ffi (ABI v1, 48 extern "C" symbols), bindings/python (ctypes), bindings/go (cgo), bindings/java (FFM 22+), bindings/dotnet (P/Invoke net8.0), bindings/ruby (Fiddle), bindings/php (ext-ffi), bindings/perl (FFI::Platypus)
  └── Planned:     Registry publication for Waves 2–3, WASI Component (WIT), MCP server
```

---

## Rust (`twinpencils-core`)

Add `twinpencils-core` as a Cargo dependency:

```toml
[dependencies]
twinpencils-core = "0.27"
```

```rust
use twinpencils_core::calendar::{calculate_payoff_quote, DayCountConvention};
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, ServicingDeposit, ServicingLoanInput,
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

    // Flexible amortization (MONTHLY_ON_BALANCE, #44) with independent 7-invariant verification
    let loan = ServicingLoanInput {
        id: "FLEX-001".into(),
        name: "Flexible Amortization Loan".into(),
        start_date: "2026-01-15".into(),
        snapshot_date: "2026-05-15".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        term_months: 24,
        contract_payment_cents: Some(47_073),
        billing_model: BillingModel::MonthlyOnBalance,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::ActualActualIcma,
        rounding_mode: RoundingMode::RoundHalfUp,
        early_payment_window_days: Some(15),
        deposits: vec![
            ServicingDeposit { id: "P1".into(), effective_date: "2026-02-15".into(), amount_cents: 47_073, ..Default::default() },
            ServicingDeposit { id: "P2".into(), effective_date: "2026-03-28".into(), amount_cents: 47_073, ..Default::default() },
        ],
        ..Default::default()
    };
    let report = evaluate_servicing_loan(&loan)?;
    let cert = certify_servicing_loan(&loan)?;
    assert_eq!(cert.status, "CERTIFIED");
    println!("Remaining principal: {}¢", report.summary.remaining_principal_cents);
    Ok(())
}
```

---

## JavaScript / TypeScript + WASM (`@samemathco/twinpencils-core`)

Zero runtime dependencies. Verified in **Node.js 20, 22, and 24** (ESM + CommonJS `require()` on Node 22.12+/24+, main thread and worker threads, Linux & Windows CI + macOS ARM64) and **Chrome** (main thread and module Web Workers). Targets **Node.js 20+** (`engines.node: ">=20.0.0"`) and standard WebAssembly/ESM hosts; **Deno, Bun, and Cloudflare Workers are currently unverified**.

### Browser / Web Worker / Bundler (Vite, Webpack, Rollup, esbuild)
```ts
import { init, evaluateServicingLoan, certifyServicingLoan } from '@samemathco/twinpencils-core';

// Initialize once at startup (loads bundled twinpencils_wasm_bg.wasm)
await init();

const loan = {
  id: 'LOAN-001',
  name: '12-Month Fixed Installment',
  startDate: '2025-01-01',
  snapshotDate: '2025-03-01',
  principalCents: 1_000_000,
  annualRateBps: 1200,
  termMonths: 12,
  billingModel: 'AMORTIZED' as const,
  allocationStrategy: 'FIFO' as const,
  convention: 'THIRTY_360' as const,
  roundingMode: 'ROUND_HALF_EVEN' as const,
  deposits: [{ id: 'D1', effectiveDate: '2025-02-01', amountCents: 88_849 }],
};

const report = evaluateServicingLoan(loan);
const cert = certifyServicingLoan(loan);
console.log(report.summary.remainingPrincipalCents, cert.status);
```

### Node.js (ESM & CommonJS)
```js
import { init, calculateFixedMonthly } from '@samemathco/twinpencils-core';

await init(); // Auto-reads bundled .wasm from disk in Node.js (Node 20.16+ also auto-bootstraps synchronously)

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

> Looking for what every option, change, report field, and warning does? See the [Integration Guide](./integration/README.md) (index, 23 pages with tested examples, and an A–Z list).

---

## Specifications & Conformance (`@samemathco/specs`)

Verify any external lending engine (or your own wrapper) against all 30 golden `transaction-log.v1` fixtures, 21 `fixed-monthly.v1` vectors, and 43 golden servicing loans (`contracts/golden-servicing-17/v1/loans.json` + `contracts/golden-servicing-25/v1/loans.json`):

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

## Planned Language Bindings (Not Yet Released)

The following bindings are not yet released on public package registries and will wrap `crates/twinpencils-core` with zero math duplication:

1. **C ABI (`crates/twinpencils-ffi` + `twinpencils.h`):** Shared native library (`libtwinpencils.{so,dylib,dll}`) with JSON-in/JSON-out + `twinpencils_free_string`, powering Python, C#/.NET (P/Invoke), Java (JNI/FFM), Go (CGo), PHP (FFI), Perl (FFI::Platypus), and Ruby (FFI).
2. **Python (`PyPI` — e.g. `samemath-twinpencils`):** Prebuilt `abi3` wheels (`manylinux`, macOS arm64/universal2, Windows x64) + typed `.pyi` stubs.
3. **WebAssembly Component Model (`WASI` / WIT):** Zero-CGo / zero-JNI consumption across Go (`wazero`), Java (`Chicory`), .NET (`Wasmtime`), and Python (`wasmtime-py`).
4. **Model Context Protocol (`@samemathco/twinpencils-mcp`):** Thin stdio MCP server exposing all 43 core functions as strict JSON-Schema tools for AI assistants.
