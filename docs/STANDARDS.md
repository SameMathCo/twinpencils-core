# Standards: where the rules come from

We know of no single standard for loan math, the way [RFC 5545](https://www.rfc-editor.org/rfc/rfc5545) is one for calendars. Most of the rules are published, though: by regulators, by states and by standards bodies. This page names the source of each calculation rule, says what the library does, and points to the test that checks it.

**How to read it**

- MUST, SHOULD and MAY are used as in [RFC 2119](https://www.rfc-editor.org/rfc/rfc2119) and [RFC 8174](https://www.rfc-editor.org/rfc/rfc8174).
- A rule has a published source or a [decision record](./decisions/0000-template.md). There is no third kind.
- **Checked:** a test in `conformance/standards/` whose name starts with the number of the rule passes.
- **Open:** the library gives another answer than the source, see the issue.
- **Stated:** a rule for the docs or for the caller. There is nothing to calculate.
- **Not offered:** the source describes something the library has no input for.
- A source says how a number is calculated. Whether a loan may be calculated that way depends on its contract and on the law where it is made. Nothing here is legal advice.

`node scripts/ci/check-standards.mjs` fails when a rule has no source, when a checked rule has no test (or only a `todo` test), when a decision-record link is missing, when a rule without a public source has no record, or when a test names a rule that isn't on this page.

All examples are $10,000.00 at 12%, so a month of interest is $100.00.

## Days

| No. | Rule | Source | Status |
|---|---|---|---|
| **D-1** | The docs MUST give the published name of every day count and say where the library differs, see [the table](#names-of-the-day-counts). | [FIX, day count codes](https://fiximate.fixtrading.org/en/FIX.Latest/cds1950.html) with the ISO 15022 codes, [FpML](https://www.fpml.org/coding-scheme/day-count-fraction-2-0.xml) with the ISDA paragraphs. Examples: ISDA [2008](https://www.isda.org/2008/12/22/30-360-day-count-conventions/) and [1999](https://www.isda.org/a/pIJEE/The-Actual-Actual-Day-Count-Fraction-1999.pdf), [MSRB G-33](https://www.msrb.org/Rules-and-Interpretations/MSRB-Rules/General/Rule-G-33), [FINRA 11620](https://www.finra.org/rules-guidance/rulebooks/finra-rules/11620), [5 CFR 1315.17](https://www.ecfr.gov/current/title-5/section-1315.17) | Checked |
| **D-2** | On a payment schedule a date has one day number, also where one period ends and the next one starts. With 30/360 a due date on the 31st MUST be day 30. The last day of February MUST stand for the loan's usual due day: day 30 for a loan due on the 30th or 31st, day 29 for the 29th, and day 28 for the 28th. | FIX codes 21 and 22 (D-1). FINRA 11620(b) (D-1), for bonds that pay on the 30th or 31st. [Appendix J (b)(3)(iv)](https://www.ecfr.gov/current/title-12/chapter-X/part-1026/appendix-Appendix%20J%20to%20Part%201026): "All months shall be considered equal." [Official Kansas comment to K.S.A. 16a-2-103](https://www.ksrevisor.gov/statutes/chapters/ch16a/016a_002_0103.html), [ADR 0006](./decisions/0006-thirty-360-month-ends.md) | Checked |
| **D-3** | With `ACTUAL_360` a year costs 365/360 of the yearly rate. The APR MUST show it. The docs SHOULD say that a state can forbid it: Kansas does for consumer loans. | [Official comment 17(c)(3)-1.ii](https://www.ecfr.gov/current/title-12/chapter-X/part-1026/appendix-Supplement%20I%20to%20Part%201026), [K.S.A. 16a-2-103(3)](https://www.ksrevisor.gov/statutes/chapters/ch16a/016a_002_0103.html) | Checked |
| **D-4** | A creditor MAY ignore February 29. `calculatePeriodInterest` supports `ignoreLeapDay: true` on actual-day counts; default servicing counts Feb 29. | K.S.A. 16a-2-103(4) (D-3), [12 CFR 1026.17(c)(3)(iv)](https://www.ecfr.gov/current/title-12/section-1026.17), [ADR 0012](./decisions/0012-closed-end-odd-days-compounding-and-pct-delinquency.md) | Checked |

## Months

| No. | Rule | Source | Status |
|---|---|---|---|
| **M-1** | A month runs to the same date of the next month, or to its last day if there is no such date. A due day of 31 comes back to the 31st. | [Illinois, 38 IAC 110.80(b)](https://www.law.cornell.edu/regulations/illinois/Ill-Admin-Code-tit-38-SS-110.80), [Minnesota, R. 2675.4170](https://www.law.cornell.edu/regulations/minnesota/Minn-R-2675-4170), [RFC 7529, 4.1](https://www.rfc-editor.org/rfc/rfc7529) (`SKIP=BACKWARD`) | Checked |
| **M-2** | A calendar day outside a full month MAY cost 1/30 of a month or 1/365 of the year. | Illinois 110.80(c) (M-1), [New York, 3 NYCRR 401.10(a)](https://www.law.cornell.edu/regulations/new-york/3-NYCRR-401.10), Minnesota (M-1): both 1/30 | Checked on `MONTHLY_ON_BALANCE`: 1/30 is `ACTUAL_360`, 1/365 is `ACTUAL_365`. For a short first bill, set `partialMonths: 'BY_DAYS'`. |
| **M-3** | In a period longer than a month the docs MUST say where the odd days are: before the full months (New York, Appendix J) or after them (Minnesota). | New York 401.10(b) (M-2), Minnesota (M-1), [ADR 0012](./decisions/0012-closed-end-odd-days-compounding-and-pct-delinquency.md) | Checked via `calculatePeriodInterest`: January 10 to March 1, 2027 gives `BEFORE_FULL_MONTHS` (NY) $173.33, `AFTER_FULL_MONTHS` (MN) $163.33, `UNIFIED` default $170.00 (`THIRTY_360`) |

## Interest

| No. | Rule | Source | Status |
|---|---|---|---|
| **I-1** | `DAILY_SIMPLE_INTEREST`: interest for each day on the principal of that day. A payment counts from the day it is received. | [7 CFR 3550.10](https://www.ecfr.gov/current/title-7/section-3550.10), "Daily simple interest". [Texas, 7 TAC 84.102(21)](https://www.law.cornell.edu/regulations/texas/7-Tex-Admin-Code-SS-84-102), "true daily earnings method" | Checked |
| **I-2** | `AMORTIZED`: the interest of the schedule, as if each payment came on its due date. | Texas 84.102(16) (I-1), "scheduled installment earnings method". [Wisconsin, a schedule line by line](https://dfi.wi.gov/Pages/ConsumerServices/WisconsinConsumerAct/ActuarialMethodInterestCalculation.aspx) | Checked |
| **I-3** | `MONTHLY_ON_BALANCE`: one month of interest for each month. With `regularPaymentsCountFrom: 'DUE_DATE'` a regular payment counts from its due date, whenever it came. | Illinois 110.80(c) (M-1), first option. [Florida 516.031(2)](https://m.flsenate.gov/Statutes/516.031), for the highest rate allowed: "one-twelfth of the annual rate for each full month". The due date: [official Kansas comment 2](https://www.ksrevisor.gov/statutes/chapters/ch16a/016a_002_0103.html), for loans secured by a home. It is from 2010, and the subsection it explains is no longer in the law. [ADR 0004](./decisions/0004-mob-regular-payments-from-due-date.md) | Checked |
| **I-4** | Unpaid interest MUST NOT become principal, unless the agreement says so (`ADD_TO_PRINCIPAL`). | United States Rule, [Story v. Livingston, 38 U.S. 359, 371 (1839)](https://www.govinfo.gov/content/pkg/USREPORTS-38/pdf/USREPORTS-38-359.pdf). The exception: [34 CFR 685.202(b)(1)](https://www.ecfr.gov/current/title-34/section-685.202), "capitalization" | Checked |
| **I-5** | The docs MUST say from which day an extra payment between two due dates lowers the interest. FHA loans: from the day it is received. VA loans: it MAY wait for the next due date, 30 days at most. | [24 CFR 203.558(a)](https://www.ecfr.gov/current/title-24/section-203.558), [38 CFR 36.4311](https://www.ecfr.gov/current/title-38/section-36.4311), [ADR 0010](./decisions/0010-mob-extra-principal-whole-vs-by-days.md), [ADR 0007](./decisions/0007-mob-split-whole-period-share.md) | Checked for `BY_DAYS`, the FHA rule. `WHOLE`, the default of `MONTHLY_ON_BALANCE`, is our decision ([ADR 0010](./decisions/0010-mob-extra-principal-whole-vs-by-days.md)): $1,000.00 on January 16 makes the interest of February 1 $90.00, not $95.00 (FHA) or $100.00 (next due date) |

## Payments

| No. | Rule | Source | Status |
|---|---|---|---|
| **P-1** | A payment goes to interest before principal. The place of the fees is an input: first in most plans for federal student loans, last for FHA loans. | [34 CFR 685.211(a)(1)(i)](https://www.ecfr.gov/current/title-34/section-685.211), [24 CFR 203.24(a)](https://www.ecfr.gov/current/title-24/section-203.24) | Checked (single bill and multi-bill `waterfallScope`, #211) |
| **P-2** | `effectiveDate` SHOULD be the day the money was received. A federal rule says so for loans secured by a home. For other loans it is the agreement. | [12 CFR 1026.36(c)(1)(i)](https://www.ecfr.gov/current/title-12/section-1026.36) | Stated |
| **P-3** | An extra payment makes the loan shorter (ACTUS `prepaymentEffect` M). It MAY lower the payment instead (A): that needs a change with `RECALCULATE`. | [ACTUS dictionary](https://github.com/actusfrf/actus-dictionary) | Stated |

## Annual percentage rate

| No. | Rule | Source | Status |
|---|---|---|---|
| **A-1** | The APR MUST be the printed one for every example in Appendix J that the library has an input for. | [Appendix J (b)(9) and (c)](https://www.govinfo.gov/content/pkg/CFR-2025-title12-vol9/pdf/CFR-2025-title12-vol9-part1026-appJ.pdf), printed pages 439 to 447, [ADR 0012](./decisions/0012-closed-end-odd-days-compounding-and-pct-delinquency.md) | Checked (21 of 21 via `calculateDatedApr`, incl. `(c)(7)(ii)` = 32.04%; 15 of 21 also through `evaluateServicingLoan`) |
| **A-2** | The law accepts an APR within 1/8 of a point of the exact one, 1/4 for an irregular loan, also from a calculation tool. The tests of the library MUST be stricter: a difference inside the tolerance still counts as wrong. | [12 CFR 1026.22(a)](https://www.ecfr.gov/current/title-12/section-1026.22), [official comment 22(b)(2)-1](https://www.ecfr.gov/current/title-12/chapter-X/part-1026/appendix-Supplement%20I%20to%20Part%201026) | Stated |
| **A-3** | Payments or rates that change by agreement from the start MUST be in the APR as agreed. | [Official comment 22(a)(1)-4](https://www.ecfr.gov/current/title-12/chapter-X/part-1026/appendix-Supplement%20I%20to%20Part%201026), Appendix J (c)(2)(i), (c)(4)(i), (c)(6)(iii) | Checked (`plannedAtOrigination: true` on `rateOverrides` and `paymentOverrides`, #211) |
| **A-4** | A creditor MAY ignore whole cents, dates moved to a business day and a slightly long or short first period. The library uses the real cents and dates. | [12 CFR 1026.17(c)(3) and (c)(4)](https://www.ecfr.gov/current/title-12/section-1026.17) | Stated |

## Rounding

| No. | Rule | Source | Status |
|---|---|---|---|
| **R-1** | The docs MUST give the published name of every rounding mode, see [the table](#names-of-the-rounding-modes). | [NIST SP 811, B.7.1](https://nvlpubs.nist.gov/nistpubs/Legacy/SP/nistspecialpublication811e2008.pdf), [General Decimal Arithmetic](https://speleotrove.com/decimal/decarith.pdf) | Checked |
| **R-2** | The docs MUST say that `ROUND_TO_EVEN` isn't banker's rounding. It turns 3.1 into 4. Banker's rounding is `ROUND_HALF_EVEN`. | NIST and General Decimal Arithmetic (R-1) | Checked |
| **R-3** | The last payment takes the cents that whole-cent payments leave over. | [Official comment 17(c)(3)-1.i](https://www.ecfr.gov/current/title-12/chapter-X/part-1026/appendix-Supplement%20I%20to%20Part%201026) | Checked |

## Late payments

| No. | Rule | Source | Status |
|---|---|---|---|
| **L-1** | For days past due, a lender MAY count 90% of a payment as a full one, or add up partial payments. Not both on one loan. | [65 FR 36903](https://www.govinfo.gov/content/pkg/FR-2000-06-12/pdf/00-14704.pdf) (June 12, 2000), for banks, [ADR 0012](./decisions/0012-closed-end-odd-days-compounding-and-pct-delinquency.md), [ADR 0016](./decisions/0016-maturity-date-and-early-ending-schedules.md) | Checked (adding up partial payments and 90% rule via `delinquencyThresholdPctBps: 9000`; mutually exclusive with non-zero `delinquencyThresholdCents`; early-ending woken term-end bills use last non-zero bill total) |
| **L-2** | A payment that is full and on time MUST NOT get a late fee because an earlier late fee is unpaid. | [16 CFR 444.4](https://www.law.cornell.edu/cfr/text/16/444.4) | Checked |
| **L-3** | When military service limits the rate to 6%, each payment goes down by the interest forgiven for its period (`REDUCE_BY_INTEREST_SAVED`). The law counts most fees as interest too, that part is up to the caller. | [50 U.S.C. 3937(a)](https://www.law.cornell.edu/uscode/text/50/3937) | Checked |

## Payoff and refunds

| No. | Rule | Source | Status |
|---|---|---|---|
| **E-1** | The docs MUST put a warning at `RULE_OF_78`: on a precomputed consumer loan of more than 61 months, a refund of interest has to be at least as good for the borrower as the actuarial method. `calculatePrecomputedRebate` emits `RULE_OF_78_PROHIBITED_OVER_61_MONTHS` when `totalMonths > 61`. | [15 U.S.C. 1615(b)](https://www.law.cornell.edu/uscode/text/15/1615), [ADR 0012](./decisions/0012-closed-end-odd-days-compounding-and-pct-delinquency.md) | Checked (via `calculatePrecomputedRebate` with `ACTUARIAL` and `RULE_OF_78`) |
| **E-2** | A loan paid in full owes no interest after the day the money is received. | [38 CFR 36.4311](https://www.ecfr.gov/current/title-38/section-36.4311) | Checked |
| **E-3** | On `MONTHLY_ON_BALANCE`, `creditUnusedDaysOnPayoff: true` refunds unused days in a period paid ahead (using that period's charged balance), and `'SAME_DAY'` refunds only days unused from payments made on the payoff day itself so split payoffs on one day match one payment. | [ADR 0017](./decisions/0017-mob-unused-days-credit-and-same-day-payoff.md) | Checked (via `evaluateServicingLoan`) |

## Mortgage servicing

| No. | Rule | Source | Status |
|---|---|---|---|
| **H-1** | Aggregate escrow analysis caps cushion at 2 months (1/6 of annual disbursements), flags surpluses of $50.00 or more for refund, and reports `deficiencyCents` as negative starting balance (`max(0, -startingBalanceCents)`) separately from `lowestProjectedBalanceCents`. | [12 CFR 1024.17](https://www.ecfr.gov/current/title-12/section-1024.17), [ADR 0013](./decisions/0013-mortgage-escrow-pmi-arm-and-buydowns.md) | Checked (via `analyzeRespaEscrow`) |
| **H-2** | Conventional borrower-paid PMI allows cancellation at 80% original LTV and terminates automatically at 78% LTV or amortization midpoint, whichever comes first; FHA MIP uses the average unpaid principal balance of each loan year and runs for life of loan when LTV > 90%, else 11 years. | [12 U.S.C. 4902](https://www.law.cornell.edu/uscode/text/12/4902), [24 CFR 203.284](https://www.ecfr.gov/current/title-24/section-203.284), [ADR 0013](./decisions/0013-mortgage-escrow-pmi-arm-and-buydowns.md) | Checked (via `evaluatePmiSchedule`) |
| **H-3** | Adjustable-rate mortgage resets clamp rate adjustments to initial, periodic, and lifetime caps/floors and recast payments (incl. neg-amort cap recasts). | [12 CFR 1026.19(b)](https://www.ecfr.gov/current/title-12/section-1026.19), [ADR 0013](./decisions/0013-mortgage-escrow-pmi-arm-and-buydowns.md) | Checked (via `evaluateArmSchedule`) |
| **H-4** | Temporary buydown schedules conserve `borrowerPayment + subsidyDraw == notePayment` every period and drain subsidy escrow to zero. | [ADR 0013](./decisions/0013-mortgage-escrow-pmi-arm-and-buydowns.md) | Checked (via `evaluateBuydownSchedule` and `certifyMortgageServicing`) |

## Revolving credit and HELOC

| No. | Rule | Source | Status |
|---|---|---|---|
| **C-1** | Payments exceeding the required minimum MUST allocate strictly to highest-APR buckets first, and excess payments above total owed are preserved as `creditBalanceCents` for carryover via `openingCreditBalanceCents`. | [15 U.S.C. 1666c](https://www.law.cornell.edu/uscode/text/15/1666c), [12 CFR 1026.53](https://www.ecfr.gov/current/title-12/section-1026.53), [12 CFR 1026.11](https://www.ecfr.gov/current/title-12/section-1026.11), [ADR 0014](./decisions/0014-revolving-credit-cards-and-heloc.md) | Checked (via `evaluateRevolvingCycle`) |
| **C-2** | Grace-eligible purchase buckets waive cycle interest when the prior statement was paid in full and payments cover the prior statement balance; cash advances remain non-grace. | [12 CFR 1026.5(b)(2)(ii)](https://www.ecfr.gov/current/title-12/section-1026.5), [ADR 0014](./decisions/0014-revolving-credit-cards-and-heloc.md) | Checked (via `evaluateRevolvingCycle`) |
| **C-3** | HELOC draw periods enforce the credit limit and transition cleanly to full repayment amortization reaching zero balance. | [ADR 0014](./decisions/0014-revolving-credit-cards-and-heloc.md) | Checked (via `evaluateHelocSchedule` and `certifyRevolvingAccount`) |

## Commercial credit, MCA, and leasing

| No. | Rule | Source | Status |
|---|---|---|---|
| **K-1** | Multi-draw credit facilities reject draws exceeding `commitmentMinorUnits`, conserve drawn/repaid/reserve balances, and allocate repayments strictly to higher-priority (senior) tranches first. | [ADR 0015](./decisions/0015-commercial-facilities-mca-and-asc842-leasing.md) | Checked (via `evaluateCreditFacility`) |
| **K-2** | Factor-rate / MCA schedules conserve `payback == sum(schedule payments)` and report exact imputed APR via Reg Z Appendix J (`calculateDatedApr`), supporting `currencyMinorUnits` `0`, `2`, and `3`. | [Appendix J (b)(9) and (c)](https://www.govinfo.gov/content/pkg/CFR-2025-title12-vol9/pdf/CFR-2025-title12-vol9-part1026-appJ.pdf), [ADR 0015](./decisions/0015-commercial-facilities-mca-and-asc842-leasing.md) | Checked (via `evaluateMcaFactorLoan`) |
| **K-3** | Lease liability and right-of-use (ROU) asset schedules converge to `0` at maturity for both `FINANCE` and `OPERATING` classifications, with straight-line total lease expense on `OPERATING` leases. | [FASB ASC 842](https://www.fasb.org/standards/accounting-standards-codification), [IFRS 16](https://www.ifrs.org/issued-standards/list-of-standards/ifrs-16-leases/), [ADR 0015](./decisions/0015-commercial-facilities-mca-and-asc842-leasing.md) | Checked (via `evaluateLeaseSchedule`) |

## Rules without a public source

We looked and found none for an unsecured consumer loan. Each one has a decision record: the rule, an example, and the readings that were rejected. The middle column is the closest rule we found for another product.

| Question | The closest published rule | Today |
|---|---|---|
| When is daily interest rounded, and what happens to the fraction of a cent? | Municipal bonds: ten decimals inside the calculation, only the result is rounded, half a cent up ([MSRB G-33(d)](https://www.msrb.org/Rules-and-Interpretations/MSRB-Rules/General/Rule-G-33)) | Three options (`PER_PAYMENT`, `WITHIN_BILLING_PERIOD`, `KEEP_FRACTION`), [ADR 0008](./decisions/0008-dsi-interest-rounding-rules.md) |
| Which payment counts as an early regular payment, and which as extra money? | Federal student loans: everything above the amount due is a prepayment. If that is at least one monthly payment, the next due date moves, unless the borrower asks for something else ([34 CFR 685.211(a)(2) and (3)](https://www.ecfr.gov/current/title-34/section-685.211)) | `earlyPaymentWindowDays`: 15, 7 or 3 days, [ADR 0009](./decisions/0009-early-payment-window.md) |
| From which day does an extra payment lower the interest, when no FHA or VA rule applies? | The FHA and VA rules themselves (I-5). They differ | `WHOLE` or `BY_DAYS` (I-5), [ADR 0010](./decisions/0010-mob-extra-principal-whole-vs-by-days.md) and [ADR 0007](./decisions/0007-mob-split-whole-period-share.md) |
| In which order do things on the same day happen? | None | Seven deterministic phases, [ADR 0011](./decisions/0011-same-day-event-order.md) and [ADR 0001](./decisions/0001-money-sent-back.md) |
| What does a new agreement do with interest that is owed or not yet billed? | When a new loan replaces an old one: Illinois lets the interest go into the new principal (110.80(d), M-1), Florida at most 60 days of it ([516.031(5)](https://m.flsenate.gov/Statutes/516.031)) | [ADR 0002](./decisions/0002-mid-month-modify-and-frequency.md) |
| What state travels across a mid-month hand-off (`closingSnapshot -> opening`)? | None | [ADR 0003](./decisions/0003-mid-month-handoff-and-pending-changes.md) |
| On `AMORTIZED`, when does a late payment settle accrued interest to date vs keep scheduled interest? | None | [ADR 0005](./decisions/0005-amortized-near-payoff-vs-ordinary-bill.md) |
| What is a loan's canonical maturity date on an early-ending schedule, and how are trailing `$0.00` bills woken and verified? | None | `summary.maturityDate` (`bill_dates.last()`), unconditional `closureChecked`, [ADR 0016](./decisions/0016-maturity-date-and-early-ending-schedules.md) |

## Names of the day counts

| `convention` | Published name | FIX | ISO 15022 | ISDA 2006, 4.16 | Difference |
|---|---|---|---|---|---|
| `ACTUAL_365` | Actual/365 (Fixed) | 7 | A005 | (d) | |
| `ACTUAL_360` | Actual/360 | 6 | A004 | (e) | |
| `ACTUAL_ACTUAL` | Actual/Actual (ISDA) | 11 | A008 | (b) | |
| `ACTUAL_ACTUAL_ICMA` | Actual/Actual (ICMA), Rule 251 | 9 | A006 | (c) | |
| `THIRTY_360`, two dates | 30E/360 | 4 | A007 | (g) | |
| `THIRTY_360`, payment schedule | 30E2/360. Due on the 31st: 30E3/360 | 21, 22 | A012, A013 | | D-2 |
| `THIRTY_360_US`, two dates | 30/360 with a February rule: 30/360 (SIA), and 30/360M for the start date | 2, 3 | | | Not Bond Basis (FIX 1, A001, ISDA (f), MSRB G-33), which has no February rule: February 28 to March 31, 2007 is 33 days there and 30 here |
| `THIRTY_360_US`, payment schedule | The same, with D-2 | | | | |
| `THIRTY_ACTUAL` | None, the library's own | | | | The days of 30E/360 over the days of the calendar year. Not 30/Actual (FIX 19, A003), which takes the year from the length of the period, and not 30/365 (FIX 18, A002) |

## Names of the rounding modes

| `roundingMode` | General Decimal Arithmetic | IEEE 754 |
|---|---|---|
| `ROUND_HALF_UP` | round-half-up | roundTiesToAway |
| `ROUND_HALF_EVEN` | round-half-even, "banker's rounding" | roundTiesToEven |
| `ROUND_HALF_DOWN` | round-half-down | |
| `ROUND_UP` | round-up | |
| `ROUND_DOWN` | round-down | roundTowardZero |
| `ROUND_CEIL` | round-ceiling | roundTowardPositive |
| `ROUND_FLOOR` | round-floor | roundTowardNegative |
| `ROUND_HALF_ODD`, `ROUND_HALF_CEIL`, `ROUND_HALF_FLOOR`, `ROUND_TO_EVEN`, `ROUND_TO_ODD` | none | none |

## Names of the loan types

[ACTUS](https://www.actusfrf.org/) is the closest thing to an RFC for loans: a public dictionary, formulas and test loans.

| Loan | ACTUS | Here |
|---|---|---|
| Level payments | `ANN`, annuity | yes |
| Interest only, the principal at the end | `PAM`, principal at maturity | yes, `interestOnlyPeriods` |
| The same principal in every payment | `LAM`, linear amortizer | no |
| Steps in the payment or the rate, agreed at the start | `LAX`, exotic linear amortizer | yes (A-3, via `plannedAtOrigination: true`) |
| Credit lines | `UMP`, undefined maturity profile | no |

## Using the texts

- US statutes, regulations, court opinions and NIST publications can be quoted. For RFCs, FIX, FpML, ISDA's examples, MSRB, FINRA and the decimal specification: short quotes with the source.
- ISO 15022, IEEE 754, the ISDA Definitions and the ICMA rules are sold. Name them and describe the rule in your own words. Their codes and paragraphs above come from the free FIX and FpML pages.
- ACTUS is CC BY-SA 4.0. Read its test loans from its own [repository](https://github.com/actusfrf/actus-tests), or keep a copy apart with its licence. Don't paste them into Apache-2.0 files.
- Give the date you read a source. The links above were read on December 26, 2026.
