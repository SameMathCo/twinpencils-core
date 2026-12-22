# twinpencils-cli

Native Rust command-line tool powered by `twinpencils-core` (sharing the exact calculation kernel compiled into WebAssembly).

## Commands

- `twinpencils-cli conformance [spec_root]` — Verify all 30 golden installment fixtures + 21 `fixed-monthly.v1` contract vectors
- `twinpencils-cli eval-log <input.json> [rules.json]` — Evaluate one `transaction-log.v1` JSON file to stdout
- `twinpencils-cli calculate <YYYY-MM-DD> <principalCents> <annualRateBps> <termMonths>` — Print deterministic amortization schedule JSON (`principalCents` in `1..=100_000_000_000_000`, `annualRateBps` in `0..=10_000`, `termMonths` in `1..=360`; invalid, negative, zero-term, or non-integer inputs fail closed with exit code `1` and `ERROR:` on stderr)
- `twinpencils-cli benchmark [loan_count=10000]` — Benchmark native portfolio verification throughput (`loan_count` in `1..=1_000_000`; invalid values or extra args fail closed with exit code `1` and `ERROR:` on stderr)

## License & Notices

Licensed under the **Apache License, Version 2.0** ([`LICENSE`](./LICENSE)). See [`NOTICE`](./NOTICE), [`THIRD_PARTY_NOTICES.md`](./THIRD_PARTY_NOTICES.md), and [`CONTRIBUTING.md`](./CONTRIBUTING.md). Provided "AS IS" without warranty or third-party financial/regulatory certification.
