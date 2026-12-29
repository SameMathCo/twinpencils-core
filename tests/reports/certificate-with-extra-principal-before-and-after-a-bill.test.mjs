// AMORTIZED: extra principal was paid in an earlier month and again on the day of a RATE or TERM change. What is owed is right,
// but the certificate refuses it: it counts the second extra payment from the last due date instead of from its own day.
// $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, FIFO, ROUND_HALF_UP; five bills of $888.49 paid on their due dates,
// $500.00 to principal on March 11 and $100.00 to principal in June. All loans made up.
// Run:  node --test certificate-with-extra-principal-before-and-after-a-bill.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const DUE = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-01'];
const RATE = { id: 'C', type: 'RATE', effectiveDate: '2026-06-11', annualRatePct: 18, payment: 'RECALCULATE' };
const TERM = { id: 'C', type: 'TERM', effectiveDate: '2026-06-11', addPayments: 3, payment: 'RECALCULATE' };
const toPrincipal = (id, effectiveDate, amountCents) => ({ id, effectiveDate, amountCents, applyTo: ['PRINCIPAL'] });
const LOAN = (snapshotDate, extras, changes) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel: 'AMORTIZED',
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', snapshotDate, changes,
  deposits: [...DUE.map((effectiveDate, i) => ({ id: `P${i + 1}`, effectiveDate, amountCents: 88_849 })), ...extras].sort((a, b) => (a.effectiveDate < b.effectiveDate ? -1 : 1)) });
function look(loan) {
  const r = tp.evaluateServicingLoan(loan), c = tp.certifyServicingLoan(loan);
  return { owed: r.summary.payoffQuoteCents, status: c.status, why: c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' ') };
}
const MARCH = toPrincipal('E', '2026-03-11', 50_000);

test('what is owed on June 11 is right by hand (passes on 0.25.0)', () => {
  // June 1 to June 11, ten days at 12% on $5,477.91 = $18.26; then $100.00 less principal: $5,377.91 + $18.26
  assert.equal(Math.round((547_791 * 0.12 * 10) / 360), 1_826);
  assert.equal(look(LOAN('2026-06-11', [MARCH, toPrincipal('X', '2026-06-11', 10_000)], [RATE])).owed, 539_617);
});

test('the certificate holds with $100.00 to principal on the day of a RATE or TERM change, or the day before (fails on 0.25.0)', () => {
  for (const change of [RATE, TERM]) for (const day of ['2026-06-10', '2026-06-11']) for (const snapshot of ['2026-06-11', '2026-06-12', '2026-06-20']) {
    const a = look(LOAN(snapshot, [MARCH, toPrincipal('X', day, 10_000)], [change]));
    assert.equal(a.status, 'CERTIFIED', `${change.type}, $100.00 on ${day}, seen ${snapshot}: ${a.why}`);
  }
});

test('one extra payment only, before or after the last bill, is certified (passes on 0.25.0, and must keep passing)', () => {
  for (const extras of [[MARCH], [toPrincipal('X', '2026-06-11', 10_000)], [toPrincipal('X', '2026-06-10', 10_000)]]) for (const snapshot of ['2026-06-11', '2026-06-20', '2026-07-01']) {
    const a = look(LOAN(snapshot, extras, [RATE]));
    assert.equal(a.status, 'CERTIFIED', `${extras[0].effectiveDate}, seen ${snapshot}: ${a.why}`);
  }
});
