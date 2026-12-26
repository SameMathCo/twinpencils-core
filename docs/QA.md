# QA for Maintainers

What a change has to pass before anyone calls it done. The commands for a full local run are in [`GEMINI.md`](../GEMINI.md#3-verification--negativeadversarial-test-expansion).

## 1. The laws every loan has to keep

They need no expected numbers, so they work on random loans.

| # | Law | Where it doesn't apply |
|---|---|---|
| 1 | A borrower who pays every bill as asked, on its due date, is never late, and the loan ends at $0.00 | |
| 2 | A loan handed over on any day (`closingSnapshot` → `opening`) goes on as in one piece | |
| 3 | A second payment that goes back in full leaves nothing behind | `MONTHLY_ON_BALANCE`: to the cent only with 30/360 |
| 4 | Paying $1.00 more never raises what is owed | `MONTHLY_ON_BALANCE`: a payment inside the early window counts for the whole month |
| 5 | Without a payment, the payoff goes up by one day of interest a day. It never falls and never jumps | `MONTHLY_ON_BALANCE`: a month is one twelfth, so the last day of a month can be a few days' worth |
| 6 | Money received minus money sent back is fees + interest + principal + money held | |
| 7 | Past due is never more than the bills due so far minus the money kept | |
| 8 | Paying every open bill as listed closes the loan, with nothing left over | |
| 9 | An interest-only bill is the interest of its period on the real balance | |
| 10 | Every value of an option gives other numbers in every model, or the input is refused | |
| 11 | The order of the lists in the input changes nothing | |
| 12 | The certificate passes on a right loan and fails on one that was tampered with | |
| 13 | A year of interest only, with every bill paid on its due date, costs exactly the yearly rate, up to half a cent for each bill | `ACTUAL_365`, `ACTUAL_360`, `ACTUAL_ACTUAL`, `THIRTY_ACTUAL`: the days of the year count. 30/360, weekly and every two weeks: 364 days |

## 2. The example is not the rule

An issue shows one loan. The fix has to hold for its neighbors, and that is where most follow-up bugs were. Test the event:

- in all three models, with `THIRTY_360`, `THIRTY_360_US`, `ACTUAL_365`, `ACTUAL_360` and `ACTUAL_ACTUAL_ICMA`, across all four payment frequencies (including semi-monthly due-day pairs)
- the day before a due date, on it, the day after, in the middle of a month, on the 31st and at the end of February
- before and after a payment, on the same day as one, and with several bills paid ahead
- between a payment and its refund
- just before and just after a hand-off
- twice, and together with one other change
- with invalid / out-of-range / overflow (`-C overflow-checks=off`) inputs

Plain loans hide bugs. A new change type or option gets its line in the random loans and `scripts/ci/laws-on-every-event.test.mjs` in the same pull request.

## 3. For each fix

1. **Copy the reporter's test into `tests/reports/`, unchanged.** See it fail on the last release: `node scripts/ci/run-reports.mjs --published <LAST> --must-fail <NAME>`.
2. **Write the rule** in one sentence. If it can be read in two ways, write a [decision record](./decisions/0000-template.md).
3. **Look for the same mistake elsewhere:** the other two models, the refund loops, the hand-off, the forecast, `verify.rs`, and the certificate. Use the table in [`ARCHITECTURE.md`](./ARCHITECTURE.md#4-if-you-change-this-also-check-that).
4. **Treat a patch in an issue as a hypothesis.** It is only known to work on what its author tried. Find a loan it gets wrong before you adopt it.
5. **Fix it once**, in the one place where the rule belongs.
6. **Run every law on every event** with new seeds (`scripts/ci/laws-on-every-event.test.mjs`), not only the family that was changed.
7. **Compare with the last release** (section 5).
8. **Answer each issue on its own:** the cause, the name of the test, and what is not covered.

## 4. Random loans

- `TWINPENCILS_PROP_SEED` picks the loans. Without it the suite always runs the same ones, so a green run says nothing new.
- Before a pull request: scale 10 with five new seeds, all families:

  ```sh
  for n in 1 2 3 4 5; do
    TWINPENCILS_PROP_SCALE=10 TWINPENCILS_PROP_SEED=$(date -u +%Y%m%d)$n \
      cargo test --release --locked -p twinpencils-core --test property_scale_suite || echo "seed $n failed"
  done
  ```

- Run the law sweep across packed artifacts:

  ```sh
  SEED=20261224 N=20 TWINPENCILS_PKG=dist/unpacked/npm-core/index.mjs \
    node --test scripts/ci/laws-on-every-event.test.mjs
  ```

- **A loan that fails becomes a fixed test first,** with its seed and case number in the name. Then it gets fixed.
- Count refused loans. A suite that skips what the library refuses can pass by refusing everything.
- Give every checkout its own `CARGO_TARGET_DIR`. Two checkouts that share one can run each other's old build.

## 5. Compare with the last release

Run the same random loans through the last release and through your branch, and list every number that is different. Each difference is either in the changelog, with its issue, or it is a new bug. This catches what the other tests can't: a fix that moves a second number. `scripts/ci/laws-on-every-event.test.mjs` does it with `OLD=/path/to/index.mjs`.

A refactoring changes nothing, on at least 5,000 loans per model.

Additional standing checks (`#204`):

- **Plain loans first.** Before the random loans, compare a grid of loans in which nothing happens: every start day of a year, every payment frequency with several pairs of due days (e.g. `[1, 15]`, `[15, 30]`, `[15, 31]`, `[16, 31]`), every day count, every model. A difference there is never a side effect. And with 30/360 a year of interest only has to cost exactly the yearly rate.
- **The models against each other.** When every bill is paid on its due date, `AMORTIZED` has to cost the same as `DAILY_SIMPLE_INTEREST`, whatever else is agreed. The only exceptions are an interest credit, added interest, a credit to principal and interest added to principal.
- **An agreement that changes nothing.** `FREQUENCY` with the frequency and the first due date the loan already has must not change a cent, also when something else follows (e.g. `SKIP`).
- **Multi-event certificate stress.** Run every new certificate check on loans with two and three events across all 3 models, not only single-event loans.

## 6. The certificate

- **A check has to be a law or a second way to calculate.** A check that repeats the engine's steps, or uses the same helper with the same mistake, passes on every wrong loan.
- A new check runs on all random families with new seeds before it ships. Rejecting a right loan is a bug too.
- When a certified loan was wrong, first ask which law it broke. Add that law, not a check for this one case.

## 7. Plant a mistake

Change the fix on purpose: flip a comparison, leave out one model, drop one of the refund loops. At least one test has to fail. If none does, the test is too weak. `cargo mutants --in-diff` does the small ones, the whole-model ones are up to you.

## 8. When a test fails

Decide which side is wrong, and write down why, before you change either. If the library is wrong, fix the library. If the test is too strict, correct the law it states, in the commit message too. Never loosen a check, skip a case or add a tolerance just to get a green run.
