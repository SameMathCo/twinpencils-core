# 0004: `MONTHLY_ON_BALANCE` `regularPaymentsCountFrom: 'DUE_DATE'`

- **Status:** accepted
- **Issues:** #178, #361
- **Models:** `MONTHLY_ON_BALANCE` only (rejected fail-closed on `DAILY_SIMPLE_INTEREST` and `AMORTIZED`)

## The rule

When `regularPaymentsCountFrom` is `'DUE_DATE'` on a `MONTHLY_ON_BALANCE` loan, each non-skipped, non-interest-only bill reduces the interest-bearing principal (`mob_interest_basis_prin`) by its scheduled principal on its due date and moves that amount into `open_billed_principal` (`mob_interest_basis_prin + open_billed_principal == remaining_principal`). A late bill therefore incurs no extra interest before maturity (a late fee may still apply). After the final due date (post-maturity), stub accrual resumes on the full remaining principal (`remaining_principal`).

Default `'RECEIVED'` preserves existing `MONTHLY_ON_BALANCE` behavior unchanged. Setting `'DUE_DATE'` on `DAILY_SIMPLE_INTEREST` or `AMORTIZED` is refused with an error (Law 10).

## Where it comes from

Feature request #178, matching the method described in [official Kansas comment 2 to K.S.A. 16a-2-103](https://www.ksrevisor.gov/statutes/chapters/ch16a/016a_002_0103.html) ("always to be computed based on scheduled due dates"). That comment is from 2010 and concerns home loans, and the subsection it explains is no longer in the statute, so it is cited here as a published example of the method rather than as controlling law.

## Example, worked by hand

$10,000.00 at 12%, 12 months from 2026-01-01, 30/360, $888.49 on the 1st. February's bill ($100.00 interest + $788.49 principal) is missed and paid one month late on March 1:

- Under `'RECEIVED'` (default): March's interest is charged on $10,000.00 (`$100.00`) because principal wasn't received on February 1.
- Under `'DUE_DATE'`: on February 1, `mob_interest_basis_prin` steps down to `$9,211.51` and `open_billed_principal` becomes `$788.49`. March's interest is charged on `$9,211.51` (`$92.12`). On March 1, the regular payment clears `open_billed_principal` (`$788.49`) first and leaves `mob_interest_basis_prin` at `$9,211.51`.
- Extra principal payments (`applyTo: ['PRINCIPAL']`), principal forgiveness, set-aside, and advances adjust `mob_interest_basis_prin` directly (clamped `0..=remaining_principal`).
- After the final due date (December 1), any unpaid balance accrues on full `remaining_principal`.
- When a `RE_AGE` clears past-due bills on `effectiveDate` (`#361`), those bills' cleared principal leaves `open_billed_principal` (`open_billed_principal` resets to `0`) and resumes bearing interest from `effectiveDate` onward so the payoff progresses smoothly with no jump on the next due date.

## Readings we rejected

| Reading | What it would give | Why not |
|---|---|---|
| Silently ignore `regularPaymentsCountFrom: 'DUE_DATE'` on DSI/AMORTIZED | No error and no behavior change | Violates Law 10 |
| Keep accruing on `remaining_principal` post-skip or inside open billed principal | Charges extra interest on late bills | Defeats the rule |
| Keep using `mob_interest_basis_prin = 0` after maturity | Free interest forever on defaulted loans | Violates Rule 5 of #178 |

## What changes for existing loans

No existing loan changes (default is `'RECEIVED'`). Opt-in via `regularPaymentsCountFrom: 'DUE_DATE'` on `MONTHLY_ON_BALANCE`.

## Tests

`tests/reports/late-bill-costs-no-extra-interest.test.mjs`, `crates/twinpencils-core/tests/integration/issue_178_suite.rs`, and `laws-on-every-event.test.mjs`.
