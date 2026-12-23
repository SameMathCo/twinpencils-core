# twinpencils-wasm

Thin `wasm-bindgen` WebAssembly boundary over `twinpencils-core` exporting 29 deterministic JSON-boundary functions (`core_version` + 28 calculation, verification, discrepancy-forensics, interest-method-comparison, servicing, monthly rollforward, multi-owner split, hardship modification solver, daily payoff-schedule, batch portfolio, and 7-invariant runtime-verification entry points).

For JavaScript and TypeScript consumers, prefer the wrapped ESM/CJS package (`@samemathco/twinpencils-core`, located at `packages/twinpencils-core` in the repository) which bundles the compiled `.wasm` binary, TypeScript declarations, and Node.js/Browser/Worker initialization.

All scalar numeric exports accept JS `number` (`f64`) and fail closed on `NaN`, `±Infinity`, fractional floats, negative values where disallowed, and out-of-range integers (no silent `.round()` or WebIDL `ToUint32` wrap/truncation). Monetary cent inputs are bounded by `twinpencils_core::MAX_MONETARY_CENTS` (`$1T`); micro-cent and extreme multi-decade JSON fields can exceed JS `Number.MAX_SAFE_INTEGER` (`2^53 - 1`) for multi-billion-dollar principals, so callers needing exact integers above `2^53 - 1` should parse the raw JSON string outputs with `BigInt`.

## License & Notices

Licensed under the **Apache License, Version 2.0** ([`LICENSE`](./LICENSE)). See [`NOTICE`](./NOTICE), [`THIRD_PARTY_NOTICES.md`](./THIRD_PARTY_NOTICES.md), and [`CONTRIBUTING.md`](./CONTRIBUTING.md). Provided "AS IS" without warranty or third-party financial/regulatory certification.
