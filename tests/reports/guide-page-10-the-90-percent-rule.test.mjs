// Guide, page 10: "with `...`, a payment of 90% is enough". The test takes the number from the page that comes with the package
// (integration/10-fees.md) and tries the library with it.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, $888.49 a month. A part of the February bill is paid on its due date, seen on February 20.
// All loans made up.  Run:  node --test guide-page-10-the-90-percent-rule.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const page = readFileSync(new URL('./integration/10-fees.md', import.meta.resolve('@samemathco/twinpencils-core')), 'utf8');
const number = Number(/`delinquencyThresholdPctBps` \|.*with `(\d+)`, a payment of 90% is enough/.exec(page)[1]);
const seen = (billingModel, paidPct) => tp.evaluateServicingLoan({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', snapshotDate: '2026-02-20',
  delinquencyThresholdPctBps: number, lateFeeRule: { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1_500 } },
  deposits: [{ id: 'P', effectiveDate: '2026-02-01', amountCents: Math.round((88_849 * paidPct) / 100) }],
});

for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
  test(`${billingModel}: with the number of page 10, 91% paid is on time, and 89%, 50% and 11% are 19 days late with a late fee`, () => {
    const says = [91, 89, 50, 11].map((paidPct) => { const r = seen(billingModel, paidPct); return `${paidPct}% paid: ${r.highlights.daysPastDue} days, ${r.lateFees.length} late fee`; });
    assert.deepEqual(says, ['91% paid: 0 days, 0 late fee', '89% paid: 19 days, 1 late fee', '50% paid: 19 days, 1 late fee', '11% paid: 19 days, 1 late fee']);
  });
}
