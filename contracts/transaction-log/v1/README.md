# transaction-log.v1 and validation-result.v1

This synthetic specification covers one fixed installment loan, full on-time payments and at most one prospective reduction to zero interest. A different product can have different rules. Keep these two profiles and their versions fixed for conformance. Changes to a profile require a new product ID. Changes to wire semantics or failure order require new contract versions.

## Three independent inputs to a comparison

| Artifact | Meaning |
| --- | --- |
| [Product rules](../../../products/fixed-installment/v1/rules.json) and [schema](../../../products/fixed-installment/v1/rules.schema.json) | A trusted operator supplies the catalog separately. The log cannot supply or override a policy. |
| [Transaction log schema](request.schema.json) and [example](../../../reference-data/installments/v1/inputs/permitted.json) | A system receives terms, product ID, reporting date and ordered cash or rate events. No reported splits or balances enter the calculation. |
| [Result schema](../../validation-result/v1/result.schema.json) and [example](../../../reference-data/installments/v1/expected/permitted.json) | The system returns one decision. The [harness](../../../conformance/README.md) separately compares a supplied result to the reference for the same case ID. |

Use decoded JSON with unique, case-sensitive keys, closed objects and no coercion. Array order matters. All numbers are safe integers in ±(2⁵³ − 1) unless a smaller range is stated. No personal identifiers, notes or timestamps. The draft 7 schemas describe structure. Calendar checks, ordering, product resolution, arithmetic and precedence also apply. For offline validation, register [the original request schema](../../fixed-monthly/v1/request.schema.json) under `https://lendpeak.invalid/contracts/fixed-monthly/v1/request.schema.json` and enable `date` checks. Schema identifiers need no network access. (The existing `https://lendpeak.invalid/...` `$id` is intentionally frozen in v1 for backward compatibility with offline JSON Schema draft-07 validators.)

## Rules and ordering

- `fixed-installment-rules.v1` has 1–16 profiles with distinct IDs. The catalog must identify `fixed-monthly.v1`, `FULL_ON_DUE_DATE`, `AFTER_SAME_DAY_PAYMENT` and `RECAST_REMAINING_KEEP_MATURITY`. Product IDs match `^[a-z][a-z0-9-]{0,39}\.v[1-9][0-9]{0,2}$`. No fallback product or inferred permission.
- `synthetic-relief.v1` specifies `PERMIT_ONCE`. A change from a positive annual rate to zero may immediately follow a full scheduled receipt on the **same date** while at least one period remains. `synthetic-locked.v1` specifies `PROHIBIT`. It rejects that same rate change. Both accept an unchanged schedule. No rule here establishes whether negative rates are permissible in another product.
- `version` is `transaction-log.v1`. Embed the original [fixed-monthly.v1 request](../../fixed-monthly/v1/README.md) unchanged in `contract`. USD principal is 10,000–100,000,000 cents. Nominal annual rate is 0–3,000 basis points (1,200 means 12%). Term is 1–12 calendar months starting on the first of a month in 2000–2099.
- Dates are proleptic Gregorian `YYYY-MM-DD` without a zone. The inclusive end-of-day `asOf` must lie between the contract start and original maturity, which can be in 2100. No events outside start through `asOf`. Every due installment through `asOf` needs a receipt. Future installments are projections.
- `events` contains 0–13 objects. Each has a unique local `id` matching `^[A-Z][A-Z0-9-]{0,23}$`, a one-based `sequence` equal to its array position, a nondecreasing `effectiveDate` and a `type`. Never sort, infer sequence, combine, deduplicate or roll dates.
- A `payment` adds only `amountCents` (1–130,000,000), positive cash received. It must equal the next full amount due on its exact due date. A `rate_change` adds only `annualRateBps`, the requested annual target in signed basis points. Zero is the sole supported target. Keeping other integer targets representable allows an explicit unsupported response.
- No irregular payments, reversals, backdating, extensions, capitalization, fees, daily accrual, writeoffs or other rate paths. An incomplete history cannot establish that a borrower missed a payment.

## Calculated result

Compute the original fixed schedule. Each first-to-first interval is 30 days on 30E/360. With principal P cents, n periods and r = annualRateBps / 120000, quote P × r / (1 − (1 + r)⁻ⁿ) or P / n at zero. Round the quote once and each opening balance × r separately to the nearest cent with ties to even, using exact arithmetic. No sub-cent carry. Principal is payment less rounded interest, except the final principal clears the entire remaining balance. The final payment may differ from the quote.

On a permitted change, preserve every completed row including interest on the just-paid installment. Start a new zero-rate fixed segment on that payment date with its closing principal and the original count of unpaid months. Both segments must fit fixed-monthly.v1. Keep original due dates, period numbers and maturity. A new principal below 10,000 cents or a new start in 2100 falls outside the supported recast.

Return `version: validation-result.v1`, `status: CALCULATED`, product ID, as-of date, USD currency, original quote, maturity date and the full schedule. Use the exact field names in the result schema. Each row includes its applicable annual rate and receipt ID, or `paymentId: null` for a forecast. `asOfBalanceCents` is principal after actual receipts only, without accrued interest. `totalInterestCents` and `totalPaymentCents` cover all periods including projections. `change` is null for unchanged terms. Otherwise it identifies the event and date, completed period count, old and new rates, remaining principal and months, and new regular quote.

## Failure order

Return only `version`, `status`, `code` and `at`. Use the response version even for unknown requests. `at` is the **one-based array position** for an event failure and 0 for a non-event failure. Stop at the first failure in these passes. No partial schedule or approval accompanies a failure.

1. **Envelope.** A non-object or missing/non-string version yields `INVALID_INPUT / LOG`, an unknown version `UNSUPPORTED / LOG_VERSION`, an absent product ID `INDETERMINATE / MISSING_PRODUCT`. Bad product syntax, missing or extra envelope keys, or a missing, non-array or oversized event list yield `INVALID_INPUT / LOG`.
2. **Catalog.** An unknown string version gives `UNSUPPORTED / RULES_VERSION`. Missing, incomplete, contradictory, duplicate or unrecognized rules give `INDETERMINATE / RULES_UNAVAILABLE`. A well-formed catalog without this ID gives `UNSUPPORTED / PRODUCT`.
3. **Contract and window.** Apply the original calculator's failure order. Map `UNSUPPORTED_VERSION`, `UNSUPPORTED_VALUE` and `OUT_OF_RANGE` to `UNSUPPORTED / CONTRACT_SCOPE`, other failures to `INVALID_INPUT / CONTRACT`. Bad or out-of-window as-of date gives `INVALID_INPUT / AS_OF`.
4. **Structure of all events, in array order.** Default status here is `INVALID_INPUT`. Check object and string type (`EVENT`), unknown type (`UNSUPPORTED / EVENT_TYPE`), ID syntax (`EVENT`), then `DUPLICATE_ID`. Missing sequence gives `AMBIGUOUS / SEQUENCE_REQUIRED`. A non-integer gives `SEQUENCE_ORDER`, a previously seen sequence gives `AMBIGUOUS / DUPLICATE_SEQUENCE`, any other wrong position gives `SEQUENCE_ORDER`. Check `EVENT_DATE`, `OUTSIDE_WINDOW`, then `DATE_ORDER`. Finally check exact payload keys, integer and bounds (`EVENT`).
5. **Apply events in sequence.** For payments check `UNSUPPORTED / PAYMENT_TIMING` before `UNSUPPORTED / PAYMENT_AMOUNT`. For a change first reject any nonzero target as `UNSUPPORTED / RATE_TARGET`. Then check `RULE_VIOLATION` in order of `ZERO_PROHIBITED`, `REPEAT_CHANGE`, `AFTER_PAYMENT_REQUIRED`, `NO_REMAINING_TERM`, `NO_RATE_REDUCTION` (already zero). A permitted change outside the calculator limits gives `UNSUPPORTED / RECAST_SCOPE`.
6. **Completeness and reconciliation.** A due row without a receipt gives `INDETERMINATE / MISSING_PAYMENT`. If the adapter cannot reconcile actual receipts with the calculated schedule it returns `INDETERMINATE / REPLAY_CONFLICT`. Both use position 0.

`RULE_VIOLATION` describes only the named hypothetical policy. `INVALID_INPUT` and `AMBIGUOUS` describe problems in the log. `UNSUPPORTED` and `INDETERMINATE` establish no product decision. A comparison mismatch is separate from every one of these statuses.

### Compatibility and limits of the first failure

The following cases retain the original v1 precedence. The returned code identifies the first applicable check and does not establish that the rest of a request is well formed.

- With a recognized log version, absent `productId` wins even if other required keys are missing or `events` is malformed. An explicit null product ID instead fails the log shape check.
- For the nested contract, a present but wrong-typed `version`, `currency`, `dayCount` or `rounding` can produce `UNSUPPORTED / CONTRACT_SCOPE`. The calculator checks literal equality. An absent key at the same check produces `INVALID_INPUT / CONTRACT`. A schema validator can flag either shape before an application submits a request. Changing the adapter's first failure would require a new specification.
- Twelve receipts and one change fill the 13-event limit. A fourteenth event gives `INVALID_INPUT / LOG` at 0 before a second change can trigger `REPEAT_CHANGE`. A repeat within the limit can reach the policy check.
- When a receipt arrives after the next due date, the log cannot distinguish a late payment from an omitted intermediate receipt. With contiguous sequencing this gives `UNSUPPORTED / PAYMENT_TIMING` at the later event. A sequence gap fails earlier as `SEQUENCE_ORDER`. Only an otherwise supported history ending short of the cut-off yields `MISSING_PAYMENT`. It leaves the reason for the gap unresolved.
- The schemas alone cannot check unique IDs, chronology, cutoff completeness, rate-change eligibility or reconciliation. For example, a response with a nonzero target inside the rate bounds, a wrong total or an event failure at position 0 may fit the result shape. Exact comparison to a known case still detects these discrepancies.
