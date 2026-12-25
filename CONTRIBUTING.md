# Contributing to TwinPencils Core

We welcome bug reports, calculation edge cases, conformance vectors, documentation improvements, performance work, and language bindings that help make deterministic lending math more accurate and accessible for everyone.

## License & Contribution Terms (Inbound = Outbound)

- This core repository and its packages are licensed under the **Apache License, Version 2.0** (see [`LICENSE`](./LICENSE)).
- Under **Section 5 of the Apache License, Version 2.0**, any Contribution intentionally submitted by you for inclusion in the Work is licensed under the terms and conditions of the Apache License, Version 2.0, without any additional terms or conditions.
- **No separate Contributor License Agreement (CLA)** is currently required or active for this public core repository.
- By submitting a contribution, you represent that:
  1. You are legally entitled to submit the contribution under Apache-2.0 (it is your original work or incorporates only compatible open-source work with intact copyright and license notices).
  2. Your submission contains no secrets, credentials, personal data (PII), or proprietary third-party code or loan tapes.

## Technical Standards

1. **Single-source deterministic math:** All financial calculation logic belongs in `crates/twinpencils-core` using exact integer/rational arithmetic (`i128` + `BigUint`) wherever possible. Document any bounded floating-point exception explicitly (as in `tila.rs` Reg Z bisection and `verify.rs` whole-cent USD wire adapters).
2. **Test and conformance parity:** Before opening a pull request, run:
   ```sh
   cargo test --workspace
   cargo build --release -p twinpencils-cli
   ./target/release/twinpencils-cli conformance
   node --test conformance/comparator.test.mjs conformance/references.test.mjs
   node scripts/ci/run-reports.mjs --package <your unpacked npm package>
   ```
   Maintainers and agents run the full list in [`GEMINI.md`](https://github.com/SameMathCo/twinpencils-core/blob/main/GEMINI.md#3-verification--negativeadversarial-test-expansion). What to test is in [`docs/QA.md`](https://github.com/SameMathCo/twinpencils-core/blob/main/docs/QA.md).
3. **Wire-contract stability:** Never silently alter `fixed-monthly.v1`, `transaction-log.v1`, `validation-result.v1`, `fee-ledger.v1`, or `proof-certificate.v1` semantics, failure precedence, or schema `$id` URIs. Breaking contract changes require a new version identifier.
4. **Keep private/app layers out of scope:** This repository covers the core engine, thin bindings, CLI, specifications, conformance tests, and formal proof specs only.

## Use & Redistribution Note

Downstream users are welcome to use, modify, and redistribute these core libraries in personal, academic, open-source, or commercial software under the Apache License, Version 2.0, provided they comply with its conditions (including preserving `LICENSE`, `NOTICE`, and `THIRD_PARTY_NOTICES.md`, and stating significant changes to modified files). The software is provided **"AS IS"** without warranty or liability (Apache-2.0 Sections 7–8) and does not constitute legal advice or third-party financial/regulatory certification.
