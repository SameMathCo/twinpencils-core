// Running list 18 (#381): regressions for the 18 fixed points (Points 1-7 and 9-19).
// Point 8 (same-day payoff quote vs change order) is intentionally documented per ADR 0011 phases 6 and 7.
// Run: node --test running-list-18.test.mjs   (TWINPENCILS_PKG=/path/to/package/index.mjs tests another copy)
import test from 'node:test';
import assert from 'node:assert/strict';
const tp = await import(process.env.TWINPENCILS_PKG ? new URL(process.env.TWINPENCILS_PKG, 'file://').href : '@samemathco/twinpencils-core');
await tp.init();

const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const base = {
  id: 'RL18', name: 'RL18', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12,
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', snapshotDate: '2026-08-10',
  deposits: [],
};
const handOver = (loan, day, through) => {
  const pre = tp.evaluateServicingLoan({
    ...loan,
    snapshotDate: day,
    deposits: (loan.deposits ?? []).filter((d) => d.effectiveDate <= day),
    changes: (loan.changes ?? []).filter((c) => c.effectiveDate <= day),
    fees: (loan.fees ?? []).filter((f) => f.effectiveDate <= day),
    interestAdjustments: (loan.interestAdjustments ?? []).filter((a) => a.effectiveDate <= day),
  });
  const s = pre.closingSnapshot;
  const { interestOnlyPeriods: _io, ...rest } = loan;
  return {
    ...rest,
    startDate: day,
    snapshotDate: through,
    principalCents: s.principalCents,
    termMonths: s.paymentsLeft,
    contractPaymentCents: s.regularPaymentCents,
    paymentFrequency: s.paymentFrequency,
    opening: s,
    deposits: (loan.deposits ?? []).filter((d) => d.effectiveDate > day),
    changes: (loan.changes ?? []).filter((c) => c.effectiveDate > day),
    fees: (loan.fees ?? []).filter((f) => f.effectiveDate > day),
    interestAdjustments: (loan.interestAdjustments ?? []).filter((a) => a.effectiveDate > day),
  };
};
const wrong = (loan) => tp.certifyServicingLoan(loan).invariants.filter((i) => !i.passed).map((i) => `${i.id}: ${i.detail}`).join(' ');

for (const billingModel of MODELS) {
  test(`Point 1 (${billingModel}): temporary rate ends with next bill partially paid across hand-over`, () => {
    const loan = {
      ...base,
      billingModel,
      deposits: ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01']
        .map((effectiveDate, i) => ({ id: `P${i}`, effectiveDate, amountCents: 88_849 })),
      changes: [{
        id: 'R', type: 'RATE', effectiveDate: '2026-02-10',
        annualRatePct: 6, until: '2026-07-01', payment: 'RECALCULATE',
      }],
    };
    const one = tp.evaluateServicingLoan(loan);
    const hoIn = handOver(loan, '2026-07-15', '2026-08-10');
    const ho = tp.evaluateServicingLoan(hoIn);
    const nextOne = one.bills.find((b) => b.dueDate === '2026-08-01').totalDueCents;
    const nextHo = ho.bills.find((b) => b.dueDate === '2026-08-01').totalDueCents;
    assert.equal(nextHo, nextOne);
    assert.equal(ho.bills.at(-1).totalDueCents, one.bills.at(-1).totalDueCents);
    assert.equal(ho.summary.payoffQuoteCents, one.summary.payoffQuoteCents);
    assert.equal(wrong(hoIn), '');
  });

  test(`Point 2 (${billingModel}): 90% rule paid-ahead credit survives hand-over`, () => {
    const loan = {
      ...base,
      billingModel,
      delinquencyThresholdPctBps: 9000,
      deposits: [
        { id: 'P1', effectiveDate: '2026-02-01', amountCents: 80_000 },
        { id: 'P2', effectiveDate: '2026-03-01', amountCents: 97_698 },
        { id: 'P3', effectiveDate: '2026-04-08', amountCents: 72_000 },
      ],
    };
    for (const day of ['2026-04-20', '2026-05-03']) {
      const one = tp.evaluateServicingLoan({ ...loan, snapshotDate: day });
      const hoIn = handOver(loan, '2026-03-15', day);
      const ho = tp.evaluateServicingLoan(hoIn);
      assert.equal(ho.summary.totalPastDueCents, one.summary.totalPastDueCents, day);
      assert.equal(ho.highlights.daysPastDue, one.highlights.daysPastDue, day);
      assert.equal(wrong(hoIn), '', day);
    }
  });
}

test('Point 3 (MONTHLY_ON_BALANCE): moved due date of a bill paid ahead across hand-over', () => {
  const loan = {
    ...base,
    billingModel: 'MONTHLY_ON_BALANCE',
    deposits: [
      { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
      { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88_849 },
      { id: 'P3', effectiveDate: '2026-04-01', amountCents: 88_849 },
      { id: 'P4', effectiveDate: '2026-04-25', amountCents: 88_849 },
    ],
    changes: [{ id: 'D', type: 'DUE_DATE', effectiveDate: '2026-04-26', dueDate: '2026-05-01', newDueDate: '2026-05-12' }],
  };
  for (const day of ['2026-05-20', '2026-06-13']) {
    const one = tp.evaluateServicingLoan({ ...loan, snapshotDate: day });
    const hoIn = handOver(loan, '2026-04-28', day);
    const ho = tp.evaluateServicingLoan(hoIn);
    assert.equal(ho.summary.payoffQuoteCents, one.summary.payoffQuoteCents, day);
    assert.equal(wrong(hoIn), '', day);
  }
});

test('Point 4 (AMORTIZED): interest-only months with money paid ahead across hand-over', () => {
  const loan = {
    ...base,
    startDate: '2025-05-01',
    billingModel: 'AMORTIZED',
    interestOnlyPeriods: 3,
    snapshotDate: '2025-07-02',
    deposits: [
      { id: 'P1', effectiveDate: '2025-06-01', amountCents: 100_000 },
      { id: 'P2', effectiveDate: '2025-06-22', amountCents: 180_000 },
    ],
  };
  const one = tp.evaluateServicingLoan(loan);
  const hoIn = handOver(loan, '2025-06-04', '2025-07-02');
  const ho = tp.evaluateServicingLoan(hoIn);
  assert.equal(ho.summary.payoffQuoteCents, one.summary.payoffQuoteCents);
  assert.equal(ho.summary.payoffQuoteCents, 739_169);
  assert.equal(ho.bills.find((b) => b.remainingDueCents > 0).remainingDueCents, one.bills.find((b) => b.remainingDueCents > 0).remainingDueCents);
  assert.equal(wrong(hoIn), '');
});

test('Point 5 (AMORTIZED): new rate starting on next due date with fee, credit, or added interest', () => {
  for (const [label, extra] of [
    ['fee', { fees: [{ id: 'F', effectiveDate: '2026-03-10', amountCents: 5_000, kind: 'OTHER' }] }],
    ['credit', { interestAdjustments: [{ id: 'I', effectiveDate: '2026-03-10', amountCents: -10_000 }] }],
    ['added', { interestAdjustments: [{ id: 'I', effectiveDate: '2026-03-10', amountCents: 3_000 }] }],
  ]) {
    const loan = {
      ...base,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-03-12',
      ...extra,
      deposits: [
        { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
        { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88_849 },
      ],
      changes: [{ id: 'R', type: 'RATE', effectiveDate: '2026-04-01', annualRatePct: 6, payment: 'RECALCULATE' }],
    };
    const march = tp.evaluateServicingLoan(loan);
    assert.equal(wrong(loan), '', `${label} march`);
    const aprilBill = march.bills.find((b) => b.dueDate === '2026-04-01');
    const mayListed = march.bills.find((b) => b.dueDate === '2026-05-01').totalDueCents;
    const aprilIn = {
      ...loan,
      snapshotDate: '2026-04-15',
      deposits: [...loan.deposits, { id: 'P3', effectiveDate: '2026-04-01', amountCents: aprilBill.remainingDueCents }],
    };
    const april = tp.evaluateServicingLoan(aprilIn);
    assert.equal(wrong(aprilIn), '', `${label} april`);
    assert.equal(april.bills.find((b) => b.dueDate === '2026-05-01').totalDueCents, mayListed, label);
  }
});

test('Point 6 (MONTHLY_ON_BALANCE): DUE_DATE and BY_DAYS with MODIFY and payment on one day', () => {
  const loan = {
    ...base,
    billingModel: 'MONTHLY_ON_BALANCE',
    regularPaymentsCountFrom: 'DUE_DATE',
    partialMonths: 'BY_DAYS',
    snapshotDate: '2026-04-02',
    deposits: [
      { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
      { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88_849 },
      { id: 'P3', effectiveDate: '2026-03-20', amountCents: 10_000 },
    ],
    changes: [{ id: 'M', type: 'MODIFY', effectiveDate: '2026-03-20', firstDueDate: '2026-04-01', payments: 10 }],
  };
  const r = tp.evaluateServicingLoan(loan);
  assert.equal(wrong(loan), '');
  const pays = r.bills.filter((b) => b.remainingDueCents > 0).map((b, i) => ({ id: `B${i}`, effectiveDate: b.dueDate, amountCents: b.remainingDueCents }));
  const end = tp.evaluateServicingLoan({ ...loan, snapshotDate: pays.at(-1).effectiveDate, deposits: [...loan.deposits, ...pays] }).summary;
  assert.equal(end.payoffQuoteCents, 0);
  assert.equal(end.unallocatedOverpaymentCents, 0);
});

test('Point 7: open interest past last principal payment still projects a final payment', () => {
  for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
    const loan = {
      ...base,
      billingModel,
      contractPaymentCents: 100_000,
      snapshotDate: '2026-12-20',
      deposits: ['02', '03', '04', '05', '06', '07', '08', '09', '10', '11']
        .map((m, i) => ({ id: `P${i}`, effectiveDate: `2026-${m}-01`, amountCents: 100_000 })),
    };
    const r = tp.evaluateServicingLoan(loan);
    assert.equal(r.summary.projectedRemainingPayments, 1, billingModel);
    assert.equal(r.summary.projectedPayoffDate, '2027-01-01', billingModel);
    assert.ok(r.summary.projectedFinalPaymentCents > 0, billingModel);
    assert.equal(wrong(loan), '', billingModel);
  }
});

test('Point 9 (MONTHLY_ON_BALANCE): weekly quote minus 1 cent leaves 1 cent', () => {
  const loan = {
    ...base,
    startDate: '2025-06-01',
    termMonths: 52,
    paymentFrequency: 'WEEKLY',
    billingModel: 'MONTHLY_ON_BALANCE',
    earlyPaymentWindowDays: 14,
    snapshotDate: '2025-07-20',
  };
  const q = tp.evaluateServicingLoan(loan).summary.payoffQuoteCents;
  const paidIn = { ...loan, deposits: [{ id: 'P', effectiveDate: '2025-07-20', amountCents: q - 1 }] };
  const r = tp.evaluateServicingLoan(paidIn);
  assert.equal(r.summary.payoffQuoteCents, 1);
  assert.equal(wrong(paidIn), '');
});

test('Point 10 (MONTHLY_ON_BALANCE): WHOLE/BY_DAYS moved due date stays monotone', () => {
  const loan = {
    ...base,
    startDate: '2025-05-01',
    annualRatePct: 20.06,
    termMonths: 15,
    billingModel: 'MONTHLY_ON_BALANCE',
    regularPaymentsCountFrom: 'DUE_DATE',
    partialMonths: { periodLength: 'WHOLE', extraPrincipal: 'BY_DAYS' },
    earlyPaymentWindowDays: 0,
    snapshotDate: '2025-10-24',
    changes: [{ id: 'D', type: 'DUE_DATE', effectiveDate: '2025-08-02', dueDate: '2025-10-01', newDueDate: '2025-10-13' }],
    deposits: ['2025-07-04', '2025-07-12', '2025-08-13', '2025-09-23']
      .map((effectiveDate, i) => ({ id: `P${i}`, effectiveDate, amountCents: 75_927 })),
  };
  const q0 = tp.evaluateServicingLoan(loan).summary.payoffQuoteCents;
  const q1 = tp.evaluateServicingLoan({ ...loan, deposits: [...loan.deposits, { id: 'X', effectiveDate: '2025-09-21', amountCents: 100 }] }).summary.payoffQuoteCents;
  assert.ok(q1 <= q0, `expected ${q1} <= ${q0}`);
  assert.equal(wrong(loan), '');
});

for (const billingModel of MODELS) {
  test(`Point 11 (${billingModel}): same-day fee payment split gives identical bills`, () => {
    const loan = {
      ...base,
      billingModel,
      snapshotDate: '2026-04-10',
      fees: [{ id: 'F', effectiveDate: '2026-03-10', amountCents: 1_500, kind: 'LATE' }],
    };
    const one = tp.evaluateServicingLoan({ ...loan, deposits: [{ id: 'P', effectiveDate: '2026-04-01', amountCents: 120_000 }] });
    const two = tp.evaluateServicingLoan({
      ...loan,
      deposits: [
        { id: 'P1', effectiveDate: '2026-04-01', amountCents: 50_000 },
        { id: 'P2', effectiveDate: '2026-04-01', amountCents: 70_000 },
      ],
    });
    assert.deepEqual(two.bills.map((b) => b.remainingDueCents), one.bills.map((b) => b.remainingDueCents));
    assert.equal(two.summary.payoffQuoteCents, one.summary.payoffQuoteCents);
  });
}

test('Point 12 (MONTHLY_ON_BALANCE): weekly same-day split gives identical payoff', () => {
  const loan = {
    ...base,
    startDate: '2025-06-30',
    principalCents: 1_920_000,
    annualRatePct: 21.63,
    termMonths: 26,
    paymentFrequency: 'WEEKLY',
    contractPaymentCents: 39_671,
    convention: 'THIRTY_360_US',
    billingModel: 'MONTHLY_ON_BALANCE',
    earlyPaymentWindowDays: 14,
    snapshotDate: '2025-08-04',
  };
  const one = tp.evaluateServicingLoan({ ...loan, deposits: [{ id: 'P', effectiveDate: '2025-07-30', amountCents: 233_018 }] });
  const two = tp.evaluateServicingLoan({
    ...loan,
    deposits: [
      { id: 'P1', effectiveDate: '2025-07-30', amountCents: 167_618 },
      { id: 'P2', effectiveDate: '2025-07-30', amountCents: 65_400 },
    ],
  });
  assert.equal(two.summary.payoffQuoteCents, one.summary.payoffQuoteCents);
});

test('Point 13: payment covering per-term fee due today certifies cleanly', () => {
  for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
    const loan = {
      ...base,
      billingModel,
      snapshotDate: '2026-05-01',
      perTermFees: Array.from({ length: 12 }, (_, i) => ({ period: i + 1, feeCents: 500, label: 'Fee' })),
      deposits: [
        { id: 'P1', effectiveDate: '2026-03-01', amountCents: 89_349 },
        { id: 'P2', effectiveDate: '2026-04-01', amountCents: 89_349 },
        { id: 'P3', effectiveDate: '2026-05-01', amountCents: 40_000 },
      ],
    };
    assert.equal(wrong(loan), '', billingModel);
  }
});

test('Point 14 (MONTHLY_ON_BALANCE): LIFO excess over final bill certifies cleanly', () => {
  const loan = {
    ...base,
    startDate: '2025-09-04',
    principalCents: 1_760_000,
    annualRatePct: 19.41,
    termMonths: 3,
    billingModel: 'MONTHLY_ON_BALANCE',
    convention: 'ACTUAL_360',
    allocationStrategy: 'LIFO',
    partialMonths: 'BY_DAYS',
    snapshotDate: '2025-12-20',
    deposits: [
      { id: 'P1', effectiveDate: '2025-10-04', amountCents: 605_747 },
      { id: 'P2', effectiveDate: '2025-11-16', amountCents: 605_747 },
      { id: 'P3', effectiveDate: '2025-12-04', amountCents: 608_541 },
      { id: 'P4', effectiveDate: '2025-12-20', amountCents: 1_892 },
    ],
  };
  assert.equal(wrong(loan), '');
  assert.equal(tp.evaluateServicingLoan(loan).summary.payoffQuoteCents, 0);
});

test('Point 15 (AMORTIZED): interest added after forgive certifies cleanly', () => {
  const loan = {
    ...base,
    termMonths: 3,
    billingModel: 'AMORTIZED',
    snapshotDate: '2026-05-01',
    deposits: [
      { id: 'P1', effectiveDate: '2026-02-01', amountCents: 340_022 },
      { id: 'P2', effectiveDate: '2026-03-01', amountCents: 340_022 },
      { id: 'P3', effectiveDate: '2026-04-01', amountCents: 339_723 },
    ],
    changes: [{ id: 'F', type: 'FORGIVE', effectiveDate: '2026-04-01', forgiveRemaining: true }],
    interestAdjustments: [{ id: 'I', effectiveDate: '2026-04-10', amountCents: 200 }],
  };
  assert.equal(wrong(loan), '');
  assert.equal(tp.evaluateServicingLoan(loan).summary.payoffQuoteCents, 200);
});

test('Point 16 (AMORTIZED): per-term fee with partially paid bill and MODIFY', () => {
  const loan = {
    ...base,
    billingModel: 'AMORTIZED',
    snapshotDate: '2026-04-24',
    perTermFees: Array.from({ length: 12 }, (_, i) => ({ period: i + 1, feeCents: 500, label: 'Fee' })),
    deposits: [
      { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
      { id: 'P2', effectiveDate: '2026-03-01', amountCents: 60_000 },
    ],
    changes: [{ id: 'M', type: 'MODIFY', effectiveDate: '2026-03-20', firstDueDate: '2026-04-01', payments: 14 }],
  };
  assert.equal(wrong(loan), '');
});

for (const billingModel of MODELS) {
  test(`Point 17 (${billingModel}): paidOffDate cleared while fee is open and set when paid`, () => {
    const loan = {
      ...base,
      termMonths: 3,
      billingModel,
      fees: [{ id: 'F', effectiveDate: '2026-04-10', amountCents: 1_000, kind: 'OTHER' }],
      deposits: [
        { id: 'P1', effectiveDate: '2026-02-01', amountCents: 340_022 },
        { id: 'P2', effectiveDate: '2026-03-01', amountCents: 340_022 },
        { id: 'P3', effectiveDate: '2026-04-01', amountCents: 340_023 },
      ],
    };
    const open = tp.evaluateServicingLoan({ ...loan, snapshotDate: '2026-04-15' });
    assert.equal(open.highlights.isPaidInFull, false);
    assert.equal(open.highlights.paidOffDate ?? null, null);
    const closed = tp.evaluateServicingLoan({
      ...loan,
      snapshotDate: '2026-04-25',
      deposits: [...loan.deposits, { id: 'P4', effectiveDate: '2026-04-20', amountCents: 1_000 }],
    });
    assert.equal(closed.highlights.isPaidInFull, true);
    assert.equal(closed.highlights.paidOffDate, '2026-04-20');
  });
}

test('Point 18: certificate passes on day of MODIFY(FORGIVE, KEEP)', () => {
  for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
    const loan = {
      ...base,
      billingModel,
      snapshotDate: '2026-04-20',
      lateFeeRule: { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1_500 }, applyToLoan: true },
      deposits: [
        { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
        { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88_849 },
      ],
      changes: [{
        id: 'M', type: 'MODIFY', effectiveDate: '2026-04-20',
        firstDueDate: '2026-05-01', payments: 10, unpaidInterest: 'FORGIVE', pastDueBills: 'KEEP',
      }],
    };
    assert.equal(wrong(loan), '', billingModel);
  }
});

test('Point 19 (MONTHLY_ON_BALANCE): creditUnusedDaysOnPayoff with same-day forgiveRemaining', () => {
  const loan = {
    ...base,
    billingModel: 'MONTHLY_ON_BALANCE',
    creditUnusedDaysOnPayoff: true,
    snapshotDate: '2026-04-30',
    deposits: [
      { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
      { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88_849 },
      { id: 'P3', effectiveDate: '2026-04-01', amountCents: 88_849 },
      { id: 'P4', effectiveDate: '2026-04-20', amountCents: 88_849 },
    ],
    changes: [{ id: 'F', type: 'FORGIVE', effectiveDate: '2026-04-20', forgiveRemaining: true }],
  };
  const r = tp.evaluateServicingLoan(loan);
  assert.equal(r.summary.totalForgivenCents, 677_051);
  const april = tp.monthEndTotals({ loan, from: '2026-04-01', through: '2026-04-30' });
  assert.equal(april.interest.activity.forgivenCents, 0);
  assert.equal(april.principal.activity.forgivenCents, 677_051);
  assert.equal(wrong(loan), '');
});
