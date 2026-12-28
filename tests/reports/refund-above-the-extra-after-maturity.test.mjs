// A refund 20 cents larger than the extra on a payment that paid off a matured loan: the 20 cents are owed again.
// The bill they land on must add up, and days past due must count from the refund date, one a day, with no jump.
// All loans made up.
// Run:  node --test refund-above-the-extra-after-maturity.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

// $6,000.00 at 15% for 24 months from January 1, 2024, DAILY_SIMPLE_INTEREST, ACTUAL_365, due on the 1st; the last
// due date is January 1, 2026. Worked out without the library (one rounding per payment, half up):
//  A. Nothing is paid until February 15, 2026 (776 days): interest $1,913.42, payoff $7,913.42. A payment of $9,500.00
//     leaves $1,586.58 extra.
//  B. $2,000.00 toward principal only on June 15, 2024 (166 days of interest, $409.32, stay owed), then $7,000.00 on
//     February 15, 2026 (610 more days on $4,000.00, $1,002.74): payoff $5,412.06, extra $1,587.94.
// On March 16, 2026 the servicer refunds the extra plus 20 cents, so 20 cents of principal are owed again.
// CALCULATION_SPEC (#147, #153, #163): a CASH_REFUND applies on refund.effectiveDate, "never charging retroactive
// interest or creating false lateness before refund.effectiveDate"; it reverses the last thing the money did; a bill it
// partly reverses "settles at its actual paid totals so totalDueCents - totalPaidCents == remainingDueCents".
const LOAN = { id: 'L', name: 'L', startDate: '2024-01-01', principalCents: 600_000, annualRatePct: 15, termMonths: 24,
  billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_365', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP' };
const CASES = {
  'A (no principal-only payment)': { extra: 158_658, deposits: [{ id: 'PAY', effectiveDate: '2026-02-15', amountCents: 950_000 }] },
  'B ($2,000.00 toward principal only first)': { extra: 158_794, deposits: [
    { id: 'PO', effectiveDate: '2024-06-15', amountCents: 200_000, applyTo: ['PRINCIPAL'] },
    { id: 'PAY', effectiveDate: '2026-02-15', amountCents: 700_000 }] },
};
const REFUND_DATE = '2026-03-16';
const days = (a, b) => Math.round((Date.parse(b) - Date.parse(a)) / 864e5);
const add = (d, n) => new Date(Date.parse(`${d}T00:00Z`) + n * 864e5).toISOString().slice(0, 10);
const on = (c, snapshotDate, refund = c.extra + 20) => ({ ...LOAN, snapshotDate, deposits: c.deposits.map((d) =>
  (d.id === 'PAY' && refund != null ? { ...d, refunds: [{ id: 'R', effectiveDate: REFUND_DATE, amountCents: refund }] } : d)) });
const certify = (input) => { const c = tp.certifyServicingLoan(input);
  return [c.status, (c.invariants ?? []).filter((q) => q.passed === false).map((q) => q.detail).join(' | ')]; };

for (const [name, c] of Object.entries(CASES)) {
  test(`${name}, control (holds today): the extra, and the 20 cents owed after the refund`, () => {
    const before = tp.evaluateServicingLoan(on(c, '2026-02-15', null));
    assert.equal(before.summary.unallocatedOverpaymentCents, c.extra);
    assert.equal(tp.evaluateServicingLoan(on(c, '2026-06-30')).summary.remainingPrincipalCents, 20);
  });
  test(`${name}, control (holds today): a refund of exactly the extra leaves the loan paid in full and certified`, () => {
    const input = on(c, '2026-06-30', c.extra);
    assert.equal(tp.evaluateServicingLoan(input).summary.payoffQuoteCents, 0);
    assert.equal(certify(input)[0], 'CERTIFIED');
  });
  test(`${name}: every bill adds up and the certificate passes`, () => {
    for (const seen of [REFUND_DATE, '2026-06-30']) {
      const r = tp.evaluateServicingLoan(on(c, seen));
      for (const b of r.bills) {
        assert.equal(b.totalDueCents - b.totalPaidCents, b.remainingDueCents,
          `${seen}: bill ${b.billNo} (${b.dueDate}) due ${b.totalDueCents}, paid ${b.totalPaidCents}, left ${b.remainingDueCents}`);
      }
      const [status, detail] = certify(on(c, seen));
      assert.equal(status, 'CERTIFIED', `${seen}: ${detail}`);
    }
  });
  test(`${name}: days past due count from the refund date, one a day, never in a jump`, () => {
    const off = [];
    for (let d = REFUND_DATE; d <= '2026-07-31'; d = add(d, 1)) {
      const dpd = tp.evaluateServicingLoan(on(c, d)).highlights.daysPastDue;
      if (dpd !== days(REFUND_DATE, d)) off.push(`${d}: ${dpd} (expected ${days(REFUND_DATE, d)})`);
    }
    assert.deepEqual(off.slice(0, 4), [], `${off.length} days off`);
  });
}
