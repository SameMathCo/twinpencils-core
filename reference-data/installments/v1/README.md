# Worked synthetic installment cases

[Inputs](inputs) and [expected results](expected) pair by filename. [Reports](reports) are deliberately different system outputs for comparator tests. Keep these three sets separate. The [rules](../../../products/fixed-installment/v1/rules.json), [contract](../../../contracts/transaction-log/v1/README.md) and [conformance comparator](../../../conformance/README.md) can be used independently of any specific calculation engine.

The 30 cases include 12 calculated schedules and 18 other decisions. The static expected rows were worked from the figures below, without running the calculator to generate them. Independent arithmetic tests (`conformance/references.test.mjs` in the source repository) bracket the original quote by carrying exact debt at payments half a cent above and below it. They check interest and recast rounding by integer inequalities, reconcile receipts through the cut-off and check conservation of cash and principal. Failure expectations follow the explicit hypothetical policies and precedence. These are internal references, with no external accreditation or evidence of any actual lender's rules.

## Original three months

Use the original fixed-monthly.v1 `leap-february` example. Start with 100,000 cents on December 1, 2023 at 1,200 annual basis points. The monthly rate is 1/100 under the specified first-to-first convention. The present value of one cent on each of three dates is 100/101 + (100/101)² + (100/101)³. Dividing principal by that sum gives 34,002.211148… cents, rounded to 34,002.

| Due date | Opening | Interest before rounding | Interest | Principal | Payment | Closing |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 2024-01-01 | 100,000 | 1,000 | 1,000 | 33,002 | 34,002 | 66,998 |
| 2024-02-01 | 66,998 | 669.98 | 670 | 33,332 | 34,002 | 33,666 |
| 2024-03-01 | 33,666 | 336.66 | 337 | 33,666 | 34,003 | 0 |

All amounts are cents. Interest totals 2,007 and payments 102,007. `unchanged` and `locked-unchanged` agree on these rows.

## Prospective zero-rate change

- **permitted** pays January first. M01 then changes the rate on the same date. Divide 66,998 by two, giving 33,499 principal in February and March with zero interest. March 1 remains maturity. Interest totals 1,000 and cash totals 101,000, a 1,007-cent difference from the unchanged contract.
- **permitted-forecast** stops on January 1 after M01. Principal outstanding is 66,998. Future rows show the same amounts with null receipt IDs.
- **after-second** retains the original January and February rows. March pays the remaining 33,666. Interest totals 1,670 and cash totals 101,670.
- **recast-tie-up** changes starting principal to 100,002. The original quote is 34,002.891… and January interest 1,000.02, rounding to 34,003 and 1,000 respectively. The new balance is 66,999. Half is 33,499.5, rounding to 33,500 with a final 33,499.
- **recast-tie-down** starts at 100,005. Quote 34,003.911… rounds to 34,004 and interest 1,000.05 rounds to 1,000. Half the 67,001 balance is 33,500.5, rounding to 33,500 with a final 33,501.
- **prohibited** differs from `permitted` only in product ID. The locked profile forbids M01 at position 2. Subsequent payments cannot override that decision.

## Additional worked schedules and reporting dates

The five examples below use exact fractions for the quote and each rounding decision. All amounts are cents. `asOfBalanceCents` starts at original principal and subtracts only principal paid on or before the cut-off. Neither unpaid projected principal nor interest accruing between dates adjusts that figure. Schedule totals always cover the entire term.

- **zero-unchanged** uses the locked profile at 0% from April 1, 2025. Divide 40,001 by four to get 10,000.25. May through July each pay 10,000. August 1 clears 10,001. There is no rate-change request. Interest is zero and the final balance is zero.
- **forecast-start** starts and reports on July 1, 2024 with no receipts. At 800 bp, the monthly rate is 1/150. On 10,275 principal the exact single-payment quote is 10,343.5, rounded to 10,344. Interest of 68.5 rounds to 68, so the August 1 maturity payment is 10,343. The cut-off balance remains 10,275. The projected row has no receipt ID.

**year-rollover** begins October 1, 2024 with 123,457 principal, 600 bp and five months. The monthly rate is 1/200. Divide 123,457 by the sum of (200/201)ⁱ for i from 1 to 5. The exact quote is 40,503,822,066,380,457 / 1,616,080,200,200, or 25,063.00248… before rounding.

| Due date | Opening | Opening / 200 | Interest | Principal | Payment | Closing |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 2024-11-01 | 123,457 | 617.285 | 617 | 24,446 | 25,063 | 99,011 |
| 2024-12-01 | 99,011 | 495.055 | 495 | 24,568 | 25,063 | 74,443 |
| 2025-01-01 | 74,443 | 372.215 | 372 | 24,691 | 25,063 | 49,752 |
| 2025-02-01 | 49,752 | 248.760 | 249 | 24,814 | 25,063 | 24,938 |
| 2025-03-01 | 24,938 | 124.690 | 125 | 24,938 | 25,063 | 0 |

Interest totals 1,858 and cash totals 125,315. Two variants use the same November and December receipts.

- **forecast-mid-period** reports December 17, 2024. Principal is 123,457 − 24,446 − 24,568 = 74,443. Only 1,112 of the scheduled interest has been paid. The three projected rows have null receipt IDs. No December 17 payment, per-diem accrual or payoff quote is inferred. Full-term totals are unchanged.
- **recast-thirds** reduces the rate to zero immediately after the December 1 payment. Divide 74,443 by three to get 24,814⅓. January and February each pay 24,814, leaving 49,629 then 24,815. March 1 clears 24,815. Interest is 617 + 495 = 1,112 and total cash is 124,569. The one-cent remainder is settled at the original maturity.

## Other negative controls

| Inputs | Reason |
| --- | --- |
| before-payment, off-boundary | No immediately preceding scheduled receipt on that date |
| at-maturity, repeat-change | No periods left, or a second request after the one permitted change |
| already-zero | At 0%, 100,000 / 3 rounds to 33,333. The requested zero is no reduction |
| duplicate-id, impossible-date, future-event | ID reused, February 30, or an event after the cut-off |
| ambiguous-order, missing-sequence | Same-day sequence is duplicated or absent |
| missing-product, missing-payment | Cannot resolve policy or a due receipt is absent |
| unknown-product, extension, negative-target, partial-payment | Unmapped ID, unknown operation, −1 bp target, or incomplete cash amount outside supported behavior |
| recast-outside-scope | At 10,000 initial cents, quote 3,400.221… rounds to 3,400. Interest 100 leaves 6,700 principal, below the v1 minimum for the new segment |

## Deliberately mismatching reports

Compare `stale-interest.json` with `permitted`. P02 carries 670 cents of old interest in the 33,499 receipt, leaving principal paid of 32,829 and a 34,169 balance. P03 leaves 670 outstanding. This is one allocation difference carried forward. Compare `ignored-prohibition.json` and `wrong-rejection.json` with `prohibited`. One calculates a schedule and the other rejects for the wrong reason. All three reports have valid JSON result shapes.
