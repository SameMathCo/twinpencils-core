# 0005: `AMORTIZED` near-payoff vs ordinary bill payment

- **Status:** accepted
- **Issues:** #179
- **Models:** `AMORTIZED` (both payment application and both forecast loops)

## The rule

On an `AMORTIZED` loan before the final due date, a payment that does not exceed the open bills it covers (all unpaid bills due on or before the payment date — or, when none are due yet, the next open bill — plus owed fees and opening unpaid interest) is an **ordinary payment**, as long as a later bill still carries principal (`covered_prin < effective_rem_prin + set_aside_cents`). It becomes a **near-payoff** only when it exceeds those open bills or when those open bills already hold all remaining principal (e.g., the final bill). After the last due date, every payment continues to settle accrued days on its own date (#141).

## Where it comes from

Reconciles `CALCULATION_SPEC.md` line 114 ("ordinary late payments keep scheduled interest intact") with line 142 (near-payoff settles interest to the payment day) so borrowers who pay a billed installment in full are never left delinquent.

## Example, worked by hand

$10,000.00 at 12%, 12 months from 2026-01-01, 30/360, $888.49 on the 1st. February and March are paid on time, plus $7,560.80 extra to principal on March 1. Remaining principal is $854.34: $804.34 on April's bill and $50.00 on May's (last) bill.

- Borrower pays **$888.49** on April 14 (13 days late): April's bill asks $888.49 and holds only $804.34 of principal (< $854.34). It is an **ordinary payment**: **$0.00 past due**, **0 days late**, and May 1 payoff is **$126.11** ($50.00 principal + $76.11 scheduled interest).
- Borrower pays **$888.49** early on March 20 or March 31: next open bill is April's ($888.49, $804.34 principal < $854.34). Same rule: ordinary payment, **$0.00 past due**, May 1 payoff **$126.11**.
- Borrower pays **$889.49** (exceeds April's bill) or **$8,500.00**: exceeds `covered_open`, so near-payoff applies as before.
- On the last bill (May), `covered_prin == effective_rem_prin`, so near-payoff / `after_last_due` applies as before.

## Readings we rejected

| Reading | What it would give in the example | Why not |
|---|---|---|
| Always trigger near-payoff when `net_cash >= effective_rem_prin + set_aside_cents` (0.9.0–0.14.0) | April 14 payment takes 13 days of May's interest ($32.98), leaving borrower $32.98 past due and 13 days late | Violates Law 1 / #179 |
| Only guard `due_y <= eff` (narrow patch in #179) | Fixes late payments, but paying April's bill early on March 20 or March 31 still triggers near-payoff | Inconsistent early vs late boundary |
| Omit `proj_set_aside` in `due_paid` forecast loop | Mismatches payment loop when `set_aside_cents > 0` | Forecast drift |

## What changes for existing loans

`AMORTIZED` loans where extra principal or a higher contract payment leaves less remaining principal on the last bill than the preceding bill's interest: the penultimate bill stays ordinary (on time, early, or late), and the on-time last bill in the example changes from **$50.50 to $126.11** (paying off the whole loan on April 1 still pays only $50.00 principal).

## Tests

Laws 1, 2, 4, 8, `tests/reports/late-bill-before-a-small-last-bill.test.mjs`, and `crates/twinpencils-core/tests/integration/issue_170_171_172_174_175_179_suite.rs`.
