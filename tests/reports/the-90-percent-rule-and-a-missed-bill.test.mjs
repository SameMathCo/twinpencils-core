// delinquencyThresholdPctBps: 9000 counts a payment of at least 90% of a bill as a full one. It must not count one payment for two bills.
// When a later bill is paid and an earlier one is open (a payment sent back, or allocationStrategy LIFO), 0.25.0 shows the open bill as
// satisfied: the rule's own walk gives the later payment to the earlier bill, and the later bill is paid anyway.
// $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, ROUND_HALF_UP, $888.49 a month. All loans made up.
// Run:  node --test the-90-percent-rule-and-a-missed-bill.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const P = 88_849, MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const DUE = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01', '2026-08-01'];
const usd = (c) => `$${(c / 100).toFixed(2)}`;
const LOAN = (o) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel: 'DAILY_SIMPLE_INTEREST',
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', ...o });
const paid = (months, amount = P) => months.map((i) => ({ id: `P${i + 1}`, effectiveDate: DUE[i], amountCents: amount }));
const sentBack = (deposits, i, effectiveDate, amountCents) => deposits.map((d, k) => (k === i ? { ...d, refunds: [{ id: 'R', effectiveDate, amountCents }] } : d));
/** Past due, days and each bill's days. The certificate must hold. */
function late(loan) {
  const r = tp.evaluateServicingLoan(loan), c = tp.certifyServicingLoan(loan);
  assert.equal(c.status, 'CERTIFIED', c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' '));
  return `${usd(r.summary.totalPastDueCents)}, ${r.highlights.daysPastDue} days; ${r.bills.filter((b) => b.daysPastDue > 0).map((b) => `${b.dueDate} ${usd(b.remainingDueCents)} ${b.daysPastDue}`).join(', ')}`;
}
const both = (loan) => [late({ ...loan, delinquencyThresholdPctBps: 9000 }), late(loan)];

// Fail on 0.25.0

test('May is sent back in full after June was paid: one whole bill is past due', () => {
  for (const billingModel of MODELS) {
    const [rule, without] = both(LOAN({ billingModel, snapshotDate: '2026-06-25', deposits: sentBack(paid([0, 1, 2, 3, 4]), 3, '2026-06-20', P) }));
    assert.equal(without, '$888.49, 5 days; 2026-05-01 $888.49 5', billingModel);
    assert.equal(rule, without, billingModel);
  }
});

test('half of May is sent back, and $200.00 of it: less than 90% stays paid, so it is past due', () => {
  for (const billingModel of MODELS) for (const back of [44_425, 20_000]) {
    const [rule, without] = both(LOAN({ billingModel, snapshotDate: '2026-06-25', deposits: sentBack(paid([0, 1, 2, 3, 4]), 3, '2026-06-20', back) }));
    assert.equal(without, `${usd(back)}, 5 days; 2026-05-01 ${usd(back)} 5`, billingModel);
    assert.equal(rule, without, `${billingModel} ${usd(back)}`);
  }
});

test('LIFO: April was never paid, May and June were: April is 80 days past due on June 20', () => {
  for (const billingModel of MODELS) {
    const [rule, without] = both(LOAN({ billingModel, allocationStrategy: 'LIFO', snapshotDate: '2026-06-20', deposits: paid([0, 1, 3, 4]) }));
    assert.equal(without, '$888.49, 80 days; 2026-04-01 $888.49 80', billingModel);
    assert.equal(rule, without, billingModel);
  }
});

test('the next run after a hand-over is as late as one run (May sent back in full, July paid)', () => {
  for (const billingModel of MODELS) {
    const all = sentBack(paid([0, 1, 2, 3, 4, 5]), 3, '2026-06-20', P), loan = LOAN({ billingModel, delinquencyThresholdPctBps: 9000 });
    const opening = tp.evaluateServicingLoan({ ...loan, snapshotDate: '2026-06-25', deposits: all.slice(0, 5) }).closingSnapshot;
    const next = { ...loan, startDate: '2026-06-25', opening, principalCents: opening.principalCents, termMonths: opening.paymentsLeft, deposits: all.slice(5), snapshotDate: '2026-07-20' };
    assert.equal(late(next), '$888.49, 19 days; 2026-07-01 $888.49 19', billingModel);
  }
});

test('payments of a whole bill, half a bill or two bills: the rule changes nothing (120 random loans)', () => {
  let s = 20_260_101; const rnd = () => { s = (s * 1_103_515_245 + 12_345) % 2_147_483_648; return s / 2_147_483_648; }, pick = (a) => a[Math.floor(rnd() * a.length)];
  const plus = (day, months, days = 0) => { const [y, m, d] = day.split('-').map(Number); return new Date(Date.UTC(y, m - 1 + months, d + days)).toISOString().slice(0, 10); };
  const wrong = [];
  for (let i = 0; i < 120; i++) {
    const startDate = `2026-0${1 + Math.floor(rnd() * 6)}-${String(1 + Math.floor(rnd() * 28)).padStart(2, '0')}`, months = 4 + Math.floor(rnd() * 5);
    const base = LOAN({ startDate, principalCents: 100_000 * (3 + Math.floor(rnd() * 20)), annualRatePct: pick([6, 9.99, 12, 18, 24]), termMonths: pick([12, 18, 24, 36]),
      convention: pick(['THIRTY_360', 'ACTUAL_365', 'ACTUAL_ACTUAL_ICMA']), billingModel: pick(MODELS), allocationStrategy: pick(['FIFO', 'LIFO']) });
    const bill = tp.evaluateServicingLoan({ ...base, snapshotDate: startDate }).bills[0].totalDueCents, deposits = [];
    for (let k = 1; k <= months; k++) {
      const q = rnd(); if (q < 0.2) continue;
      deposits.push({ id: `P${k}`, effectiveDate: plus(startDate, k, rnd() < 0.25 ? Math.floor(rnd() * 25) : 0), amountCents: q < 0.3 ? Math.round(bill / 2) : q < 0.37 ? 2 * bill : bill });
    }
    const snapshotDate = plus(startDate, months, 27), d = deposits[Math.floor(rnd() * deposits.length)];
    if (d && rnd() < 0.5) {
      const day = plus(d.effectiveDate, 0, 1 + Math.floor(rnd() * 20)), amountCents = rnd() < 0.6 ? d.amountCents : Math.round(d.amountCents / 2);
      if (day <= snapshotDate) d.refunds = [{ id: 'R', effectiveDate: day, amountCents }];
    }
    const [rule, without] = both({ ...base, deposits: deposits.filter((x) => x.effectiveDate <= snapshotDate), snapshotDate });
    if (rule !== without) wrong.push(`loan ${i}: ${rule} instead of ${without}`);
  }
  assert.equal(wrong.length, 0, `${wrong.length} of 120 loans differ, the first: ${wrong[0]}`);
});

// Pass on 0.25.0, and must keep passing

test('$80.00 of May is sent back: 91% stays paid, so nothing is past due', () => {
  for (const billingModel of MODELS) {
    const loan = LOAN({ billingModel, delinquencyThresholdPctBps: 9000, snapshotDate: '2026-06-25', deposits: sentBack(paid([0, 1, 2, 3, 4]), 3, '2026-06-20', 8_000) });
    assert.equal(late(loan), '$0.00, 0 days; ', billingModel);
  }
});

test('five payments of 90% in a row count as five full ones', () => {
  for (const billingModel of MODELS) for (const allocationStrategy of ['FIFO', 'LIFO']) {
    const loan = LOAN({ billingModel, allocationStrategy, delinquencyThresholdPctBps: 9000, snapshotDate: '2026-06-25', deposits: paid([0, 1, 2, 3, 4], 79_965) });
    assert.equal(late(loan), '$0.00, 0 days; ', `${billingModel} ${allocationStrategy}`);
  }
});

test('the last payment is sent back: one bill is past due from that day', () => {
  for (const billingModel of MODELS) {
    const loan = LOAN({ billingModel, delinquencyThresholdPctBps: 9000, snapshotDate: '2026-06-25', deposits: sentBack(paid([0, 1, 2, 3, 4]), 4, '2026-06-20', P) });
    assert.equal(late(loan), '$888.49, 5 days; 2026-06-01 $888.49 5', billingModel);
  }
});
