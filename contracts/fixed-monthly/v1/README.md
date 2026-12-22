# fixed-monthly.v1

A local, synthetic **contract schedule** for a single fixed-rate, fully amortizing USD loan. It answers how much should be due on each date under one set of assumptions. Verify separately replays actual synthetic receipts and compares servicing records. A schedule alone cannot explain a particular servicer's rules or certify a difference as an error.

The wire format is a decoded JSON value with unique object keys. Field names and string values are case sensitive. Object order is immaterial, array order matters. Parsers must preserve numeric values and reject duplicate keys or invalid JSON before calling the calculator. A number such as `1200.0` is an integer if its value is integral. A decoder that rounds fractional input to an integer has already lost information. JavaScript class instances, accessors, proxies and inherited properties are outside the wire contract. Local evaluation is exposed through `twinpencils-core`, `twinpencils-wasm` (`@samemathco/twinpencils-core`), and `twinpencils-cli`. A change to these rules, shapes or error semantics requires another version.

- [Request schema](request.schema.json) and [response schema](response.schema.json) describe the closed shapes in JSON Schema draft 7. The rules below govern arithmetic, dates relative to the request, schedule length, valid code/field combinations and error precedence. A response can pass structural validation while violating those rules.
- [Success vectors](examples.json) and [error vectors](errors.json) each contain a list of `{name, input, expected}` records. Compare the whole response with `expected` using exact JSON value equality, with no numeric tolerance or additional rounding.
- The canonical Rust implementation (`twinpencils-core::fixed_monthly`) uses calendar dates and exact integer arithmetic without clock, storage, network, identifiers, random state or UI. Only ordinary JSON integers cross the boundary.

## Required inputs

| Key | Accepted value |
| --- | --- |
| version | `fixed-monthly.v1` |
| currency | `USD`. Every amount is an integer number of cents |
| dayCount | `30E/360`. Each first-of-month interval is 30 days, including February |
| rounding | `HALF_EVEN`. Nearest cent, exact ties to the even cent |
| startDate | Gregorian date `YYYY-MM-01` in 2000–2099, without time or zone |
| principalCents | 10,000–100,000,000 inclusive |
| annualRateBps | 0–3,000 inclusive, nominal annual basis points. 1,200 means 12% |
| termMonths | 1–12 inclusive, one payment in arrears per calendar month |

No additional fields, personal data, transaction imports, fees, taxes, irregular dates, holiday shifts, partial payments, changes of rate or balance, delinquency, deferrals, compounding of unpaid interest or alternative rounding conventions are supported. The limits describe this synthetic profile only.

## Success and arithmetic

The result includes `version`, `ok: true`, `currency`, `regularPaymentCents`, `totalInterestCents`, `totalPaymentCents` and `schedule`. Use exact rational arithmetic through each rounding point. Do not round a daily or monthly rate.

1. Let P be principal cents, n the number of months and r = annualRateBps / 120000. The regular payment is the rounded value of P / n at zero rate, otherwise P × r / (1 − (1 + r)⁻ⁿ).
2. Return n rows ordered by `period`, numbered 1 through n. Each `dueDate` is startDate plus that many calendar months, possibly in 2100. The first `openingCents` is P. Each subsequent opening is the prior `closingCents`.
3. Compute `interestCents` by rounding opening × r. Discard the sub-cent difference. For periods before maturity, `principalCents` is regular payment minus interest. At maturity it is the full opening balance.
4. In each row `paymentCents` equals principal plus rounded interest. Closing equals opening minus principal. Closing ends at zero. Sum the interest and payments separately to get the totals. Total payments equal P plus total interest. Even a one-period loan can have a different actual last payment from the quoted regular payment.

## Failure order

Return only `{"version":"fixed-monthly.v1","ok":false,"error":{"code":"…","field":"…"}}`. The response version identifies this calculator even when the requested version is unknown. Return the first failure in this order. Never echo rejected values or unknown keys.

1. A non-object, null or array gives `INVALID_OBJECT` at `$`.
2. Check version. A missing required key at **any** field check gives `REQUIRED` at that key. A different version gives `UNSUPPORTED_VERSION` at version.
3. Any extra key gives `UNKNOWN_FIELD` at `$`.
4. Check currency, dayCount and rounding, in order. Anything except the specified literal gives `UNSUPPORTED_VALUE` at that field.
5. Check startDate. A non-string, a value outside the exact ASCII `YYYY-MM-DD` format or an impossible date gives `INVALID_DATE`. Check calendar validity before the supported range. Use the proleptic Gregorian calendar with four-digit years 0000–9999. Year 0000 is divisible by 400, so `0000-01-01` and `0000-02-29` are valid dates outside the profile and give `UNSUPPORTED_VALUE`. `0000-02-30` gives `INVALID_DATE`. Implementations whose date libraries start at year 1 must account for this explicitly. Only first-of-month starts in 2000–2099 are accepted.
6. Check principalCents, annualRateBps and termMonths, in order. A value other than an integer in ±(2⁵³ − 1) gives `INVALID_INTEGER`. A safe integer outside the field limits gives `OUT_OF_RANGE`. No string or boolean coercion.

## Reference derivation

The static examples were worked separately from engine output. For nonzero rates the present value of one cent per month was summed using 80-digit decimal arithmetic. Divide P by that sum for the payment. Exact ties were resolved with fractions. Independent arithmetic checks bracket each reference payment by compounding the debt without rounding at payments half a cent above and below it, check the sign at maturity and parity at equality, and verify each reference interest amount against opening × basis points × 30 / 3,600,000 by cross multiplication.

- **leap-february** starts with 100,000 cents at 12%. The discount sum is 100/101 + (100/101)² + (100/101)³. Payment is 34,002.211148… cents before rounding. Interest is 1,000, then 669.98 → 670, then 336.66 → 337. Final payment is 33,666 + 337 = 34,003 cents. Total interest is 2,007 cents.
- **zero-rate-even** divides 10,001 by two. The first 5,000.5 rounds to 5,000. The remaining 5,001 clears the debt.
- **daily-division-tie** gives exactly 12,000 × 5 / 120,000 = 0.5 cent of interest, rounding to zero.
- **interest-up-payment-down** gives 67.5 cents of interest, rounded to 68. The mathematical payment of 10,192.5 rounds to 10,192, while the final amount due is 10,125 + 68 = 10,193.
- **interest-down-payment-up** uses 800 / 120,000 = 1 / 150 per month. Interest is 10,275 / 150 = 68.5 cents, rounded to 68. The regular payment of 10,343.5 rounds up to 10,344. The single payment due is 10,275 + 68 = 10,343.
- **zero-rate-tie-up** divides 10,003 by two. The regular payment of 5,001.5 rounds up to 5,002. The remaining payment is 5,001.
- **two-period-tie** gives 10,050 × 10,201 / 20,100 = 5,100.5 cents. Payment rounds to 5,100 and first interest of 100.5 rounds to 100.
- **verify-101** gives 106,618.546414… cents per month before rounding. The first balance of 1,105,381 generates 11,053.81 → 11,054 cents of March interest. The synthetic servicing extract shows 12,000, a 946-cent difference. The full schedule totals 79,423 cents of interest. Verify replays only the first four receipts for this loan.

The tests compare the stored contractual quote, current quote, dated rows and totals against the engine. In addition to the eight worked schedules, they exercise 288 combinations of start date, principal, rate and term at the profile boundaries. Those comparisons test consistency. Both implementations share the payment primitive. The worked references and independent arithmetic checks supply separate evidence. These tests establish no real lender conformance.

## Scope of the engine comparison

The v1 calculator uses integer arithmetic and only half-even rounding to cents. Broader `twinpencils-core` APIs also support additional day-count conventions and all 12 rounding modes (for example, $100.50 for two months at 12% gives an exact payment of $51.005: $51.00 half-even and $51.01 half-up). Those broader modes do not extend `fixed-monthly.v1`.

A payment at maturity may differ from the regular quote in either direction. Compare the two amounts directly.

## Verification

Run the canonical Rust conformance suite via `twinpencils-core` / `twinpencils-cli`:

```sh
cargo test -p twinpencils-core
cargo build --release -p twinpencils-cli
./target/release/twinpencils-cli conformance
```
