# @samemathco/specs

Zero-dependency specification and conformance kit for TwinPencils Core wire contracts:
- `contracts/fixed-monthly/v1/` (JSON Schema draft-07, 8 worked examples, 13 error vectors)
- `contracts/transaction-log/v1/` (JSON Schema draft-07, rules & failure order)
- `contracts/validation-result/v1/` (JSON Schema draft-07)
- `contracts/golden-servicing-17/v1/loans.json` (18 golden consumer servicing scenarios `A1`–`A13`, `B1`–`B4`, `C1` with exact-cent expected outputs across DSI, Amortized, ICMA, dated fees, skips, SCRA, mid-life onboarding, settlements, and payment rules)
- `products/fixed-installment/v1/` (synthetic product rules catalog & schema)
- `reference-data/installments/v1/` (30 golden input/expected cases + 3 deliberately wrong servicer reports)
- `conformance/` (zero-dependency Node.js comparator CLI & module)

Note: Existing `.schema.json` files freeze their v1 `$id` URI (`https://lendpeak.invalid/...`) and `title` fields for offline JSON Schema draft-07 `$ref` compatibility.

## License & Notices

Licensed under the **Apache License, Version 2.0** ([`LICENSE`](./LICENSE)), subject to all license terms, redistribution conditions (Section 4), trademark exclusions (Section 6), and "AS IS" warranty/liability disclaimers (Sections 7–8). See [`NOTICE`](./NOTICE) and [`CONTRIBUTING.md`](./CONTRIBUTING.md). Synthetic reference data does not constitute third-party financial/regulatory certification.
