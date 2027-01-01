// Money that is given up (a fee with FORGIVE, unpaid interest with MODIFY): month-end totals, what counts as forgiven, and the certificate.
// Run: node --test a-fee-that-is-given-up.test.mjs   (TWINPENCILS_PKG=/path/to/package/index.mjs tests another copy)
import test from 'node:test';
import assert from 'node:assert/strict';
const tp = await import(process.env.TWINPENCILS_PKG ? new URL(process.env.TWINPENCILS_PKG, 'file://').href : '@samemathco/twinpencils-core');
await tp.init();

// $10,000.00 at 12% for 12 months, $888.49 a month. Paid on February 1 and March 1, nothing after that: $8,415.14 principal.
const base = {
  id: 'FEE', name: 'FEE', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12,
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', snapshotDate: '2026-04-30',
  deposits: ['2026-02-01', '2026-03-01'].map((effectiveDate, i) => ({ id: `P${i}`, effectiveDate, amountCents: 88_849 })),
};
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const lateFee = { fees: [{ id: 'F', effectiveDate: '2026-04-11', amountCents: 1_500, kind: 'LATE' }] };
const feesInTheBills = { perTermFees: Array.from({ length: 12 }, (_, i) => ({ period: i + 1, feeCents: 500, label: 'Service' })) };
const giveUp = (more) => ({ changes: [{ id: 'C', type: 'FORGIVE', effectiveDate: '2026-04-20', ...more }] });
const april = (loan, from = '2026-04-01') => tp.monthEndTotals({ loan, from, through: '2026-04-30' });
const wrong = (loan) => tp.certifyServicingLoan(loan).invariants.filter((i) => !i.passed).map((i) => i.detail).join(' ');

for (const billingModel of MODELS) {
  const loan = { ...base, billingModel };

  test(`${billingModel}: a late fee of $15.00 is given up, April's interest stays what it is without the fee`, () => {
    const plain = april(loan).interest.activity, got = april({ ...loan, ...lateFee, ...giveUp({ feesCents: 1_500 }) });
    if (billingModel !== 'AMORTIZED') assert.equal(plain.chargedCents, 8_415); // $8,415.14 x 12% x 30/360
    assert.equal(got.interest.activity.chargedCents, plain.chargedCents);
    assert.equal(got.interest.activity.forgivenCents, 0);
    assert.deepEqual([got.fees.activity.chargedCents, got.fees.activity.forgivenCents, got.fees.closingCents], [1_500, 1_500, 0]);
    // The second half of April: the fee was charged before, so nothing is charged and $15.00 are given up.
    const half = april({ ...loan, ...lateFee, ...giveUp({ feesCents: 1_500 }) }, '2026-04-16').fees;
    assert.deepEqual([half.openingCents, half.activity.chargedCents, half.activity.forgivenCents, half.closingCents], [1_500, 0, 1_500, 0]);
  });

  test(`${billingModel}: the rest is given up while a late fee is open, the certificate passes`, () => {
    const closed = { ...loan, ...lateFee, ...giveUp({ forgiveRemaining: true }) }, owed = tp.evaluateServicingLoan({ ...loan, ...lateFee, snapshotDate: '2026-04-20' }).summary;
    if (billingModel !== 'AMORTIZED') assert.equal(owed.payoffQuoteCents, 841_514 + 13_745 + 1_500); // 49 days of interest
    assert.equal(tp.evaluateServicingLoan(closed).summary.totalForgivenCents, owed.payoffQuoteCents);
    assert.equal(wrong(closed), '');
    const m = april(closed);
    assert.equal(m.principal.activity.forgivenCents + m.interest.activity.forgivenCents + m.fees.activity.forgivenCents, owed.payoffQuoteCents);
    assert.deepEqual([m.fees.activity.chargedCents, m.fees.activity.forgivenCents, m.fees.activity.waivedCents], [1_500, 1_500, 0]);
  });

  test(`${billingModel}: the rest is given up on a loan with a fee in every bill, what is forgiven is the payoff of that day`, () => {
    const with5 = { ...loan, ...feesInTheBills }, owed = tp.evaluateServicingLoan({ ...with5, snapshotDate: '2026-04-20' }).summary;
    if (billingModel !== 'AMORTIZED') assert.equal(owed.payoffQuoteCents, 842_519 + 13_761 + 500); // only April's $5.00 is due
    const closed = { ...with5, ...giveUp({ forgiveRemaining: true }) };
    assert.equal(tp.evaluateServicingLoan(closed).summary.totalForgivenCents, owed.payoffQuoteCents);
    assert.deepEqual([april(closed).fees.activity.chargedCents, april(closed).fees.activity.forgivenCents], [500, 500]);
    assert.equal(wrong(closed), '');
  });

  test(`${billingModel}: a fee that was waived with its own waivedDate stays under waived`, () => {
    const waived = { ...loan, fees: [{ ...lateFee.fees[0], waivedDate: '2026-04-15' }], ...giveUp({ forgiveRemaining: true }) }, f = april(waived).fees.activity;
    assert.deepEqual([f.chargedCents, f.forgivenCents, f.waivedCents], [1_500, 0, 1_500]);
    assert.equal(wrong(waived), '');
  });

  test(`${billingModel}: a new agreement drops the unpaid interest and keeps the missed bill`, () => {
    const at = (l) => tp.evaluateServicingLoan({ ...l, snapshotDate: '2026-04-20' }).summary.payoffQuoteCents;
    const agreed = { ...loan, changes: [{ id: 'C', type: 'MODIFY', effectiveDate: '2026-04-20', firstDueDate: '2026-05-01', payments: 10, unpaidInterest: 'FORGIVE', pastDueBills: 'KEEP' }] };
    // AMORTIZED: 19 days on the $7,610.80 of the schedule, the missed bill keeps its $84.15. The others: 49 days on $8,415.14.
    const givenUp = billingModel === 'AMORTIZED' ? 4_820 : 13_745;
    assert.equal(at(loan) - at(agreed), givenUp);
    assert.equal(tp.evaluateServicingLoan(agreed).summary.totalForgivenCents, givenUp);
    assert.equal(april(agreed).interest.activity.forgivenCents, givenUp);
    assert.equal(wrong(agreed), '');
  });
}
