// $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, `MONTHLY_ON_BALANCE`, an agreed payment of $1,000.00.
// $200.00 of principal is SET_ASIDE on February 10. Seven payments are made on time, then nothing.
// On December 20 the borrower owes $3,648.88: $3,569.59 is past due, and $79.29 is left for January 1. Of that $79.29, $20.88 is the interest
// since December 1 on $3,296.16.
// Money set aside bears no interest. So a payment that covers the rest of the principal ends the month on its own day, and the interest up to
// that day is owed. Since 0.23.0 (#280) a payment does that. The bill of January 1 still counts the money set aside, and leaves that interest out.
// All loans made up.  Run:  node --test the-last-bill-with-money-set-aside.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const first = (month) => new Date(Date.UTC(2026, month - 1, 1)).toISOString().slice(0, 10);
const LOAN = (more = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel: 'MONTHLY_ON_BALANCE',
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', earlyPaymentWindowDays: 0, contractPaymentCents: 100_000,
  changes: [{ type: 'SET_ASIDE', id: 'ASIDE', effectiveDate: '2026-02-10', principalCents: 20_000 }], ...more });
/** `count` payments of `amountCents` from February 1 on. */
const paid = (count, amountCents = 100_000) => Array.from({ length: count }, (_, i) => ({ id: `P${String(i + 1).padStart(2, '0')}`, effectiveDate: first(i + 2), amountCents }));
const run = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, snapshotDate });
/** What the open bills ask, by the day the money is due: everything past due today in one payment, every later bill on its due date. */
function asked(report, today) {
  const byDay = new Map();
  for (const b of report.bills) if (b.remainingDueCents > 0) { const on = b.dueDate > today ? b.dueDate : today; byDay.set(on, (byDay.get(on) ?? 0) + b.remainingDueCents); }
  return [...byDay].sort().map(([effectiveDate, amountCents], i) => ({ id: `ASKED${i}`, effectiveDate, amountCents }));
}

for (const partialMonths of ['WHOLE', 'BY_DAYS']) {
  const loan = LOAN({ partialMonths, deposits: paid(7) });
  test(`${partialMonths}: a payment of what is past due lowers the payoff by the amount paid`, () => {
    const before = run(loan, '2026-12-20').summary, pay = before.totalPastDueCents;
    const after = run({ ...loan, deposits: [...loan.deposits, { id: 'LATE', effectiveDate: '2026-12-20', amountCents: pay }] }, '2026-12-20').summary;
    assert.equal(`${usd(before.payoffQuoteCents)} owed, ${usd(pay)} paid, ${usd(after.payoffQuoteCents)} left`, '$3648.88 owed, $3569.59 paid, $79.29 left');
  });
  for (const [today, bill] of [['2026-12-02', '$59.51'], ['2026-12-20', '$79.29'], ['2026-12-31', '$90.27']]) {
    test(`${partialMonths}: the bill of January 1, seen on ${today}, asks for the interest up to that day too`, () => {
      const report = run(loan, today);
      assert.equal(usd(report.bills.find((b) => b.dueDate === '2027-01-01')?.remainingDueCents ?? 0), bill);
    });
  }
  test(`${partialMonths}: other amounts, days and numbers of payments: whoever pays the bills as listed owes nothing after that`, () => {
    const wrong = []; let looks = 0;
    for (const principalCents of [20_000, 60_000, 100_000]) for (const amount of [88_849, 100_000, 120_000]) for (const count of [6, 8, 10]) for (const today of ['2026-10-20', '2026-11-11', '2026-12-28', '2027-01-20']) {
      const l = LOAN({ partialMonths, contractPaymentCents: amount, changes: [{ type: 'SET_ASIDE', id: 'ASIDE', effectiveDate: '2026-02-10', principalCents }], deposits: paid(count, amount).filter((p) => p.effectiveDate <= today) });
      const report = run(l, today); if (report.summary.payoffQuoteCents === 0) continue; looks++;
      const payments = asked(report, today), end = run({ ...l, deposits: [...l.deposits, ...payments] }, payments.at(-1).effectiveDate).summary;
      const certified = tp.certifyServicingLoan({ ...l, snapshotDate: today }, report).status;
      if (end.payoffQuoteCents || end.unallocatedOverpaymentCents || certified !== 'CERTIFIED') wrong.push(`${usd(principalCents)} set aside, ${count} x ${usd(amount)}, ${today}: ${usd(end.payoffQuoteCents)} still owed, ${usd(end.unallocatedOverpaymentCents)} too much, ${certified}`);
    }
    assert.ok(looks > 80); assert.equal(`${wrong.length} wrong. ${wrong[0] ?? ''}`, '0 wrong. ');
  });
}
