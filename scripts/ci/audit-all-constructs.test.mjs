// Proactive cross-construct self-audit covering servicing pairwise matrices,
// revolving (4 methods + bucket permutation invariance), HELOC, closed-end,
// mortgages, commercial (facility, MCA, ASC 842 leases), fee ledger, TILA APR,
// and helper/portfolio APIs.
//
// Run: TWINPENCILS_PKG=./packages/twinpencils-core/index.mjs node --test scripts/ci/audit-all-constructs.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import { pathToFileURL } from 'node:url';

const pkgSpec = process.env.TWINPENCILS_PKG
  ? pathToFileURL(process.env.TWINPENCILS_PKG).href
  : '@samemathco/twinpencils-core';
const tp = await import(pkgSpec);
await tp.init();

const MODELS = ['AMORTIZED', 'DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE'];
const CONVENTIONS = ['THIRTY_360', 'ACTUAL_365', 'ACTUAL_360', 'ACTUAL_ACTUAL_ICMA'];

function assertCert(loan, label) {
  const rep = tp.evaluateServicingLoan(loan);
  const cert = tp.certifyServicingLoan(loan);
  assert.equal(cert.invariants.length, 7, `${label}: expected 7 invariants`);
  const failed = cert.invariants.filter((i) => !i.passed);
  assert.equal(cert.status, 'CERTIFIED', `${label}: ${JSON.stringify(failed)}`);
  return rep;
}

function assertPayoffCloses(loan, label) {
  const rep = assertCert(loan, `${label} (before)`);
  if (rep.summary.payoffQuoteCents <= 0) return rep;
  const paid = {
    ...loan,
    deposits: [
      ...(loan.deposits ?? []),
      { id: '__AUDIT_PO__', effectiveDate: loan.snapshotDate, amountCents: rep.summary.payoffQuoteCents },
    ],
  };
  const after = assertCert(paid, `${label} (paid)`);
  assert.equal(after.summary.payoffQuoteCents, 0, `${label}: payoff did not close`);
  assert.equal(after.highlights.isPaidInFull, true, `${label}: not paid in full`);
  assert.equal(
    after.summary.unallocatedOverpaymentCents,
    rep.summary.unallocatedOverpaymentCents,
    `${label}: unexpected extra overpayment`
  );
  return rep;
}

test('audit: servicing pairwise matrix (models x conventions x rebates x IO x changes x fees x refunds x handoff)', () => {
  let checked = 0;
  for (const billingModel of MODELS) {
    for (const convention of CONVENTIONS) {
      const base = {
        id: `AUD-${billingModel}-${convention}`,
        name: 'Audit',
        startDate: '2026-01-01',
        snapshotDate: '2026-02-15',
        principalCents: 600_000,
        annualRatePct: 12,
        termMonths: 12,
        billingModel,
        convention,
        allocationStrategy: 'FIFO',
        roundingMode: 'ROUND_HALF_UP',
        deposits: [{ id: 'P1', effectiveDate: '2026-02-01', amountCents: 53_309 }],
      };
      // Pairwise: origination rebate x perTermFees x extra principal
      for (const method of ['NONE', 'PRO_RATA_TIME', 'RULE_OF_78']) {
        const l = {
          ...base,
          originationFeeCents: method === 'NONE' ? 0 : 12_000,
          originationFeeRebateMethod: method,
          perTermFees: [{ period: 2, feeCents: 500, financeCharge: true }],
          deposits: [
            ...base.deposits,
            { id: 'EX', effectiveDate: '2026-02-05', amountCents: 50_000, applyTo: ['PRINCIPAL'] },
          ],
        };
        assertPayoffCloses(l, `${billingModel}/${convention}/reb=${method}`);
        checked++;
      }
      // Pairwise: IO + FORGIVE
      const io = {
        ...base,
        termMonths: 4,
        interestOnlyPeriods: 2,
        deposits: [],
        changes: [{ id: 'F', effectiveDate: '2026-01-20', type: 'FORGIVE', interestCents: 1_000 }],
      };
      const ioRep = assertPayoffCloses(io, `${billingModel}/${convention}/IO+FORGIVE`);
      const ioDeps = ioRep.bills
        .filter((b) => b.remainingDueCents > 0)
        .map((b) => {
          const eff = b.dueDate < io.snapshotDate ? io.snapshotDate : b.dueDate;
          return { id: b.dueDate, effectiveDate: eff, amountCents: b.remainingDueCents };
        });
      if (ioDeps.length > 0) {
        const ioPaid = assertCert(
          { ...io, snapshotDate: ioDeps.at(-1).effectiveDate, deposits: ioDeps },
          `${billingModel}/${convention}/IO+FORGIVE listed`
        );
        assert.equal(ioPaid.summary.payoffQuoteCents, 0);
        assert.equal(ioPaid.summary.unallocatedOverpaymentCents, 0);
      }
      checked++;
      // Pairwise: handoff with overpayment + standalone ad-hoc refund
      const q0 = assertCert(base, `${billingModel}/${convention}/handoff base`).summary.payoffQuoteCents;
      const over = assertCert(
        {
          ...base,
          deposits: [
            ...base.deposits,
            { id: 'OVER', effectiveDate: '2026-02-15', amountCents: q0 + 4_321 },
          ],
        },
        `${billingModel}/${convention}/handoff over`
      );
      assert.equal(over.closingSnapshot.unallocatedOverpaymentCents, 4_321);
      const resOver = assertCert(
        { ...base, opening: over.closingSnapshot, deposits: [], snapshotDate: '2026-02-20' },
        `${billingModel}/${convention}/handoff over resume`
      );
      assert.equal(resOver.summary.unallocatedOverpaymentCents, 4_321);
      checked++;
    }
    // Pairwise: same-day TERM / RATE / FREQUENCY / MODIFY / SKIP / SET_ASIDE / ADD_TO_PRINCIPAL
    const d = '2026-03-15';
    const changesets = [
      [{ id: 'T', type: 'TERM', effectiveDate: d, addPayments: 3, payment: 'RECALCULATE' }],
      [{ id: 'R', type: 'RATE', effectiveDate: d, annualRatePct: 9, payment: 'RECALCULATE' }],
      [{ id: 'FR', type: 'FREQUENCY', effectiveDate: d, paymentFrequency: 'BI_WEEKLY', firstDueDate: '2026-04-01' }],
      [{ id: 'M', type: 'MODIFY', effectiveDate: d, firstDueDate: '2026-04-01', payments: 10, paymentCents: 60_000 }],
      [{ id: 'SK', type: 'SKIP', effectiveDate: '2026-03-10', dueDate: '2026-04-01', interest: 'NEXT_BILL' }],
      [{ id: 'SA', type: 'SET_ASIDE', effectiveDate: d, principalCents: 20_000 }],
      [{ id: 'AT', type: 'ADD_TO_PRINCIPAL', effectiveDate: d, interestCents: 'ALL' }],
    ];
    for (const changes of changesets) {
      assertPayoffCloses(
        {
          id: `AUD-CHG-${billingModel}-${changes[0].id}`,
          name: 'Chg',
          startDate: '2026-01-01',
          snapshotDate: d,
          principalCents: 600_000,
          annualRatePct: 12,
          termMonths: 12,
          billingModel,
          convention: 'THIRTY_360',
          allocationStrategy: 'FIFO',
          roundingMode: 'ROUND_HALF_UP',
          perTermFees: [{ period: 2, feeCents: 500, financeCharge: true }],
          deposits: [
            { id: 'P1', effectiveDate: '2026-02-01', amountCents: 53_309 },
            { id: 'EX', effectiveDate: '2026-02-10', amountCents: 60_000, applyTo: ['PRINCIPAL'] },
          ],
          changes,
        },
        `${billingModel}/chg=${changes[0].id}`
      );
      checked++;
    }
    // Small-balance write-off + later refund + FORGIVE
    const sbLoan = {
      id: `AUD-SB-${billingModel}`,
      name: 'SB',
      startDate: '2026-01-01',
      snapshotDate: '2026-01-20',
      principalCents: 100_000,
      annualRatePct: 12,
      termMonths: 12,
      billingModel,
      convention: 'THIRTY_360',
      allocationStrategy: 'FIFO',
      roundingMode: 'ROUND_HALF_UP',
      smallBalanceCents: 100,
      deposits: [],
    };
    const sq = assertCert(sbLoan, `${billingModel}/SB q`).summary.payoffQuoteCents;
    const sbRes = assertCert(
      {
        ...sbLoan,
        snapshotDate: '2026-01-25',
        deposits: [
          { id: 'P', effectiveDate: '2026-01-20', amountCents: sq - 40, refunds: [{ id: 'R', effectiveDate: '2026-01-22', amountCents: 3_000 }] },
        ],
        changes: [{ id: 'F', effectiveDate: '2026-01-24', type: 'FORGIVE', principalCents: 1_500 }],
      },
      `${billingModel}/SB+refund+forgive`
    );
    assert.ok(sbRes.summary.writtenOffSmallBalanceCents <= 100);
    checked++;
  }
  assert.ok(checked >= 80);
});

test('audit: revolving 4 methods, closing credit, bucket permutation invariance & HELOC', () => {
  const methods = ['AVERAGE_DAILY_BALANCE', 'DAILY_BALANCE', 'PREVIOUS_BALANCE', 'ADJUSTED_BALANCE'];
  for (const balanceMethod of methods) {
    const mk = (reversed) => {
      const buckets = [
        { id: 'B1', kind: 'PURCHASE', openingBalanceCents: 40_000, annualRatePct: 24 },
        { id: 'B2', kind: 'CASH_ADVANCE', openingBalanceCents: 40_000, annualRatePct: 24 },
        { id: 'B3', kind: 'BALANCE_TRANSFER', openingBalanceCents: 20_000, annualRatePct: 18 },
      ];
      if (reversed) buckets.reverse();
      return {
        cycleStartDate: '2026-01-01',
        cycleEndDate: '2026-01-31',
        balanceMethod,
        priorStatementBalanceCents: 100_000,
        priorMinPaymentDueCents: 2_500,
        priorStatementPaidInFull: false,
        roundingMode: 'ROUND_HALF_UP',
        buckets,
        transactions: [
          { date: '2026-01-15', kind: 'PAYMENT', amountCents: 100_500 },
          { date: '2026-01-20', kind: 'CHARGE', amountCents: 10_000, bucketId: 'B1' },
        ],
      };
    };
    const r1 = tp.evaluateRevolvingCycle(mk(false));
    const r2 = tp.evaluateRevolvingCycle(mk(true));
    assert.equal(r1.totalInterestCents, r2.totalInterestCents, `${balanceMethod} interest order invariant`);
    assert.equal(r1.closingTotalCents, r2.closingTotalCents, `${balanceMethod} closing order invariant`);
    const cert = tp.certifyRevolvingAccount({ cycle: mk(false) });
    assert.equal(cert.status, 'CERTIFIED', `${balanceMethod} cert`);
  }

  const heloc = tp.evaluateHelocSchedule({
    startDate: '2026-01-01',
    creditLimitCents: 10_000_000,
    openingBalanceCents: 2_500_000,
    drawMonths: 12,
    repaymentMonths: 24,
    annualRatePct: 8.5,
    roundingMode: 'ROUND_HALF_UP',
  });
  assert.equal(heloc.periods.length, 36);
  assert.equal(heloc.periods.at(-1).closingBalanceCents, 0);
  assert.equal(
    tp.certifyRevolvingAccount({
      heloc: {
        startDate: '2026-01-01',
        creditLimitCents: 10_000_000,
        openingBalanceCents: 2_500_000,
        drawMonths: 12,
        repaymentMonths: 24,
        annualRatePct: 8.5,
        roundingMode: 'ROUND_HALF_UP',
      },
    }).status,
    'CERTIFIED'
  );
});

test('audit: closed-end, mortgage, commercial, fee ledger, TILA APR & helper APIs', () => {
  const fm = tp.calculateLoanSchedule('2026-01-01', 1_000_000, 1200, 12);
  assert.equal(fm.schedule.length, 12);
  assert.equal(fm.schedule.at(-1).closingCents, 0);

  const pi = tp.calculatePeriodInterest({
    startDate: '2026-01-01',
    endDate: '2026-02-01',
    principalCents: 1_000_000,
    annualRatePct: 12,
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_UP',
  });
  assert.ok(pi.interestCents > 0);

  for (const method of ['RULE_OF_78', 'ACTUARIAL']) {
    const reb = tp.calculatePrecomputedRebate({
      principalCents: 1_000_000,
      totalPrecomputedInterestCents: 10_000,
      totalMonths: 12,
      elapsedMonths: 6,
      annualRatePct: 12,
      method,
      roundingMode: 'ROUND_HALF_UP',
    });
    assert.ok(reb.unearnedRebateCents >= 0 && reb.unearnedRebateCents <= 10_000);
  }

  const apr = tp.calculateDatedApr({
    advances: [{ date: '2026-01-01', amountCents: 1_000_000 }],
    payments: fm.schedule.map((r) => ({ date: r.dueDate, amountCents: r.paymentCents })),
  });
  assert.ok(Math.abs(apr.annualPercentageRatePct - 12.0) < 0.05);

  const escrow = {
    startingBalanceCents: 120_000,
    cushionMonths: 2,
    disbursements: [{ month: 6, amountCents: 180_000, label: 'Tax' }],
  };
  assert.ok(Number.isFinite(tp.analyzeRespaEscrow(escrow).recommendedMonthlyPaymentCents));

  const pmi = {
    startDate: '2026-01-01',
    originalPropertyValueCents: 40_000_000,
    originalLoanAmountCents: 36_000_000,
    annualRatePct: 6.5,
    termMonths: 360,
    pmiAnnualRateBps: 50,
    pmiType: 'BORROWER_PAID_CONVENTIONAL',
  };
  assert.ok(tp.evaluatePmiSchedule(pmi).periods.length > 0);

  const arm = {
    startDate: '2026-01-01',
    principalCents: 30_000_000,
    termMonths: 360,
    initialAnnualRatePct: 6.0,
    fixedPeriods: 60,
    adjustmentIntervalPeriods: 12,
    marginBps: 250,
    initialCapBps: 200,
    periodicCapBps: 100,
    lifetimeCapBps: 500,
    indexRatesBps: [{ effectivePeriod: 61, indexBps: 450 }],
  };
  assert.equal(tp.evaluateArmSchedule(arm).periods.length, 360);

  const buydown = {
    startDate: '2026-01-01',
    principalCents: 30_000_000,
    termMonths: 360,
    noteAnnualRatePct: 7.0,
    yearlyReductionsBps: [200, 100],
  };
  assert.ok(tp.evaluateBuydownSchedule(buydown).totalSubsidyEscrowCents > 0);
  assert.equal(tp.certifyMortgageServicing({ escrow, pmi, arm, buydown }).status, 'CERTIFIED');

  const fac = tp.evaluateCreditFacility({
    startDate: '2026-01-01',
    commitmentMinorUnits: 50_000_000,
    termMonths: 3,
    annualRatePct: 8.0,
    undrawnFeeBps: 50,
    convention: 'ACTUAL_360',
    draws: [{ period: 1, amountMinorUnits: 20_000_000 }],
  });
  assert.ok(fac.totalInterestMinorUnits > 0);

  const mca = tp.evaluateMcaFactorLoan({
    startDate: '2026-01-01',
    advanceAmountMinorUnits: 1_000_000,
    factorRateMillionths: 1_250_000,
    paymentCount: 100,
    paymentFrequencyDays: 1,
    currencyMinorUnits: 0,
  });
  assert.equal(mca.paybackAmountMinorUnits, 1_250_000);

  const lease = tp.evaluateLeaseSchedule({
    startDate: '2026-01-01',
    termMonths: 12,
    monthlyLeasePaymentMinorUnits: 100_000,
    discountRatePct: 6.0,
    classification: 'FINANCE',
  });
  assert.equal(lease.periods.at(-1).closingLiabilityMinorUnits, 0);

  const loan = {
    id: 'AUD-HELPER',
    name: 'Helper',
    startDate: '2026-01-01',
    snapshotDate: '2026-02-15',
    principalCents: 500_000,
    annualRatePct: 12,
    termMonths: 12,
    billingModel: 'AMORTIZED',
    convention: 'THIRTY_360',
    allocationStrategy: 'FIFO',
    roundingMode: 'ROUND_HALF_UP',
    deposits: [{ id: 'P1', effectiveDate: '2026-02-01', amountCents: 44_424 }],
  };
  assert.equal(tp.generatePayoffSchedule(loan, '2026-02-15', '2026-02-20').days.length, 6);
  const cmp = tp.compareInterestMethods({
    loan,
    a: { billingModel: 'AMORTIZED' },
    b: { billingModel: 'DAILY_SIMPLE_INTEREST' },
  });
  assert.ok(cmp);
  const me = tp.monthEndTotals({ loan, from: '2026-01-01', through: '2026-03-31' });
  assert.ok(me.principal && me.interest && me.fees);
  const rep = tp.evaluateServicingLoan(loan);
  const sp = tp.splitBetweenOwners({
    report: rep,
    owners: [{ id: 'A', shareBps: 6000 }, { id: 'B', shareBps: 4000 }],
  });
  assert.equal(sp.ownerTotals.length, 2);
  const mod = tp.findModificationTerms({
    loan,
    effectiveDate: '2026-02-15',
    firstDueDate: '2026-03-01',
    targetPaymentCents: 30_000,
  });
  assert.ok(typeof mod.achievedPaymentCents === 'number' && mod.payments > 0);

  const fees = tp.replayFeeLedger({
    version: 'fee-ledger.v1',
    loanId: 'AUD-FEE',
    asOf: '2026-02-15',
    contract: {
      startDate: '2026-01-01',
      principalCents: 500_000,
      annualRatePct: 12,
      termMonths: 12,
      waterfall: 'FEES_INTEREST_PRINCIPAL',
      feeRules: tp.mergeFeeRules(),
    },
    events: [{ id: 'F1', sequence: 1, effectiveDate: '2026-02-12', period: 1, type: 'fee_assess', feeCode: 'LATE_FEE', amountCents: 1_500 }],
  });
  assert.equal(fees.status, 'CALCULATED', JSON.stringify(fees));
  assert.ok(tp.compareFeeLedger(fees));

  const vc = {
    servicingLoan: loan,
    posted: [{ depositId: 'P1', principalCents: 39_424, interestCents: 5_000, feesCents: 0 }],
  };
  assert.ok(tp.verifyLoan(vc, '2026-02-15'));
  assert.ok(tp.explainLoanDifferences(vc, '2026-02-15'));
});

test('audit: Batch 2 cross-construct laws (#358-#371)', () => {
  // #358: late partial refund keeps interest paid (principal reversed first)
  for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
    const r = assertCert({
      id: `B2-358-${billingModel}`, name: 'B2', startDate: '2026-01-01', snapshotDate: '2026-03-25',
      principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
      convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
      deposits: [{ id: 'P1', effectiveDate: '2026-03-20', amountCents: 150_000, refunds: [{ id: 'R1', effectiveDate: '2026-03-25', amountCents: 100_000 }] }],
    }, `#358 ${billingModel}`);
    const ref = assertCert({
      id: `B2-358R-${billingModel}`, name: 'B2', startDate: '2026-01-01', snapshotDate: '2026-03-25',
      principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
      convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
      deposits: [{ id: 'P1', effectiveDate: '2026-03-20', amountCents: 50_000 }],
    }, `#358 ref ${billingModel}`);
    assert.equal(r.summary.totalPaidInterestCents, ref.summary.totalPaidInterestCents, billingModel);
  }

  // #359: extra payment beyond due bills on recalc day lowers payment (DSI/MOB) and never raises it (AMORTIZED)
  for (const billingModel of MODELS) {
    const base = {
      id: `B2-359-${billingModel}`, name: 'B2', startDate: '2026-01-01', snapshotDate: '2026-03-01',
      principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
      convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
      changes: [{ id: 'R', type: 'RATE', effectiveDate: '2026-03-01', annualRatePct: 6, payment: 'RECALCULATE' }],
    };
    const exact = assertCert({ ...base, deposits: [{ id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 }, { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88_849 }] }, `#359 exact ${billingModel}`);
    const extra = assertCert({ ...base, deposits: [{ id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 }, { id: 'P2', effectiveDate: '2026-03-01', amountCents: 188_849 }] }, `#359 extra ${billingModel}`);
    const exactJune = exact.bills.find((b) => b.dueDate === '2026-06-01').totalDueCents;
    const extraJune = extra.bills.find((b) => b.dueDate === '2026-06-01').totalDueCents;
    if (billingModel === 'AMORTIZED') {
      assert.equal(extraJune, exactJune, billingModel);
    } else {
      assert.ok(extraJune < exactJune, billingModel);
    }
  }

  // #361: DUE_DATE + RE_AGE smooth daily payoff across due date
  const qApr30 = assertCert({
    id: 'B2-361', name: 'B2', startDate: '2026-01-01', snapshotDate: '2026-04-30',
    principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel: 'MONTHLY_ON_BALANCE',
    regularPaymentsCountFrom: 'DUE_DATE', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
    changes: [{ id: 'RA', type: 'RE_AGE', effectiveDate: '2026-04-10', moveMissedToEnd: false }],
  }, '#361 Apr 30').summary.payoffQuoteCents;
  const qMay1 = assertCert({
    id: 'B2-361', name: 'B2', startDate: '2026-01-01', snapshotDate: '2026-05-01',
    principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel: 'MONTHLY_ON_BALANCE',
    regularPaymentsCountFrom: 'DUE_DATE', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
    changes: [{ id: 'RA', type: 'RE_AGE', effectiveDate: '2026-04-10', moveMissedToEnd: false }],
  }, '#361 May 1').summary.payoffQuoteCents;
  assert.equal(qMay1 - qApr30, 333);

  // #367: 90% rule partial-payment handoff parity across all 3 models
  for (const billingModel of MODELS) {
    const l = {
      id: `B2-367-${billingModel}`, name: 'B2', startDate: '2026-01-01', snapshotDate: '2026-05-20',
      principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88_849, billingModel,
      convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', delinquencyThresholdPctBps: 9_000,
      deposits: [
        { id: 'P1', effectiveDate: '2026-02-02', amountCents: 75_069 },
        { id: 'P2', effectiveDate: '2026-03-01', amountCents: 60_000 },
        { id: 'P3', effectiveDate: '2026-04-03', amountCents: 34_916 },
        { id: 'P4', effectiveDate: '2026-05-08', amountCents: 80_000 },
      ],
    };
    const one = assertCert(l, `#367 one ${billingModel}`);
    const snap = assertCert({ ...l, snapshotDate: '2026-04-15', deposits: l.deposits.slice(0, 3) }, `#367 snap ${billingModel}`).closingSnapshot;
    const ho = assertCert({ ...l, opening: snap, deposits: l.deposits.slice(3) }, `#367 ho ${billingModel}`);
    assert.equal(ho.highlights.daysPastDue, one.highlights.daysPastDue, billingModel);
    assert.equal(ho.summary.totalPastDueCents, one.summary.totalPastDueCents, billingModel);
  }

  // #370: monthEndTotals forgiveness conservation
  for (const billingModel of MODELS) {
    const me = tp.monthEndTotals({
      loan: {
        id: `B2-370-${billingModel}`, name: 'B2', startDate: '2026-01-01', snapshotDate: '2026-04-30',
        principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
        convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
        deposits: [
          { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
          { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88_849 },
          { id: 'P3', effectiveDate: '2026-04-01', amountCents: 88_849 },
        ],
        changes: [{ id: 'F', type: 'FORGIVE', effectiveDate: '2026-04-16', forgiveRemaining: true }],
      },
      from: '2026-04-01',
      through: '2026-04-30',
    });
    assert.equal(me.principal.activity.forgivenCents, 761_080, billingModel);
    assert.equal(me.principal.activity.chargedCents, 0, billingModel);
  }

  // #371: tomorrow's rate change leaves today's payoff unchanged across all 3 models
  for (const billingModel of MODELS) {
    const base = {
      id: `B2-371-${billingModel}`, name: 'B2', startDate: '2026-01-01', snapshotDate: '2026-03-19',
      principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
      convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
      deposits: [
        { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
        { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88_849 },
        { id: 'EX', effectiveDate: '2026-03-01', amountCents: 300_000, applyTo: ['PRINCIPAL'] },
      ],
    };
    const without = assertPayoffCloses(base, `#371 without ${billingModel}`);
    const withLater = assertPayoffCloses({
      ...base,
      changes: [{ id: 'R', type: 'RATE', effectiveDate: '2026-03-20', annualRatePct: 6, payment: 'RECALCULATE' }],
    }, `#371 withLater ${billingModel}`);
    assert.equal(withLater.summary.payoffQuoteCents, without.summary.payoffQuoteCents, billingModel);
  }
});

test('audit: single-call evaluateServicingLoan/Portfolio certify: true (with and without include)', () => {
  const loan = {
    id: 'AUD-CERT-FLAG',
    name: 'Audit Cert Flag',
    startDate: '2026-01-01',
    snapshotDate: '2026-03-15',
    principalCents: 1_000_000,
    annualRatePct: 12,
    termMonths: 12,
    billingModel: 'DAILY_SIMPLE_INTEREST',
    convention: 'ACTUAL_365',
    allocationStrategy: 'FIFO',
    roundingMode: 'ROUND_HALF_UP',
    deposits: [{ id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 }],
  };
  const plain = tp.evaluateServicingLoan(loan);
  assert.equal('certificate' in plain, false);

  const certified = tp.evaluateServicingLoan({ ...loan, certify: true });
  assert.equal(certified.certificate.status, 'CERTIFIED');
  assert.equal(certified.certificate.invariants.length, 7);
  assert.equal(certified.certificate.engines.length, 1);

  const filtered = tp.evaluateServicingLoan({ ...loan, include: ['SUMMARY'], certify: true });
  assert.ok(filtered.summary);
  assert.equal(filtered.bills, undefined);
  assert.equal(filtered.certificate.status, 'CERTIFIED');
  assert.equal(filtered.certificate.invariants.length, 7);

  const port = tp.evaluateServicingPortfolio([loan], { include: ['SUMMARY'], certify: true });
  assert.equal(port.succeeded, 1);
  assert.equal(port.items[0].report.certificate.status, 'CERTIFIED');
  assert.equal(port.items[0].report.certificate.invariants.length, 7);
});

test('audit: v0.30.0 cross-construct laws (#374, #375, #376, #377)', () => {
  // #374: AMORTIZED paid-ahead perTermFees causes zero late fees and closes at $0.00.
  const l374 = {
    id: 'AUD-374', name: 'AUD-374', startDate: '2026-01-01', snapshotDate: '2026-05-15',
    principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88_849,
    billingModel: 'AMORTIZED', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
    perTermFees: [{ period: 3, feeCents: 500, label: 'Fee' }],
    lateFeeRule: { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1_500 }, applyToLoan: true },
    deposits: [
      { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
      { id: 'P2', effectiveDate: '2026-02-15', amountCents: 177_698 },
      { id: 'P3', effectiveDate: '2026-05-01', amountCents: 88_849 },
    ],
    certify: true,
  };
  const r374 = tp.evaluateServicingLoan(l374);
  assert.equal(r374.summary.totalPastDueCents, 0);
  assert.equal(r374.lateFees.length, 0);
  assert.equal(r374.certificate.status, 'CERTIFIED');

  // #375: Late MOB DUE_DATE + TERM(RECALCULATE) certifies cleanly via single-call certify: true.
  const r375 = tp.evaluateServicingLoan({
    id: 'AUD-375', name: 'AUD-375', startDate: '2026-01-01', snapshotDate: '2026-03-18',
    principalCents: 1_000_000, annualRatePct: 12, termMonths: 12,
    billingModel: 'MONTHLY_ON_BALANCE', regularPaymentsCountFrom: 'DUE_DATE',
    convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
    deposits: [{ id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 }],
    changes: [{ id: 'C', type: 'TERM', effectiveDate: '2026-03-15', addPayments: 2, payment: 'RECALCULATE' }],
    certify: true,
  });
  assert.equal(r375.summary.payoffQuoteCents, 935_132);
  assert.equal(r375.certificate.status, 'CERTIFIED');

  // #376: No-past-due RE_AGE on MOB DUE_DATE changes no payoff.
  const base376 = {
    id: 'AUD-376', name: 'AUD-376', startDate: '2026-01-01', snapshotDate: '2026-05-06',
    principalCents: 1_000_000, annualRatePct: 12, termMonths: 12,
    billingModel: 'MONTHLY_ON_BALANCE', regularPaymentsCountFrom: 'DUE_DATE',
    convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
    deposits: [
      { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
      { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88_849 },
      { id: 'P3', effectiveDate: '2026-04-01', amountCents: 88_849 },
      { id: 'P4', effectiveDate: '2026-04-19', amountCents: 60_000 },
    ],
  };
  const withRa = tp.evaluateServicingLoan({
    ...base376,
    changes: [{ id: 'RA', type: 'RE_AGE', effectiveDate: '2026-04-21', moveMissedToEnd: false }],
    certify: true,
  });
  assert.equal(withRa.summary.payoffQuoteCents, 709_824);
  assert.equal(withRa.summary.payoffQuoteCents, tp.evaluateServicingLoan(base376).summary.payoffQuoteCents);
  assert.equal(withRa.certificate.status, 'CERTIFIED');

  // #377: Partial refund of late payment reaching next bill matches smaller payment split exactly.
  const base377 = {
    id: 'AUD-377', name: 'AUD-377', startDate: '2026-01-01', snapshotDate: '2026-03-25',
    principalCents: 1_000_000, annualRatePct: 12, termMonths: 12,
    billingModel: 'MONTHLY_ON_BALANCE', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
  };
  const small377 = tp.evaluateServicingLoan({
    ...base377,
    deposits: [
      { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
      { id: 'P2', effectiveDate: '2026-03-18', amountCents: 50_000 },
    ],
  });
  const back377 = tp.evaluateServicingLoan({
    ...base377,
    deposits: [
      { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
      { id: 'P2', effectiveDate: '2026-03-18', amountCents: 120_000, refunds: [{ id: 'R', effectiveDate: '2026-03-25', amountCents: 70_000 }] },
    ],
    certify: true,
  });
  assert.equal(back377.depositTraces[1].allocatedInterestCents, small377.depositTraces[1].allocatedInterestCents);
  assert.equal(back377.depositTraces[1].allocatedPrincipalCents, small377.depositTraces[1].allocatedPrincipalCents);
  assert.equal(back377.certificate.status, 'CERTIFIED');

  // #378: SKIP after hand-over with money already paid on the skipped bill matches single-run evaluation.
  const make378 = (billingModel, interest, deposits, extra = {}) => ({
    id: 'AUD-378', name: 'AUD-378', startDate: '2026-01-01', principalCents: 1_000_000,
    annualRatePct: 12, termMonths: 12, billingModel, convention: 'THIRTY_360',
    allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', deposits,
    changes: [{ id: 'S', type: 'SKIP', effectiveDate: '2026-04-26', dueDate: '2026-05-01', interest }],
    ...extra,
  });
  const hand378 = (loan, handDay, snapDay) => {
    const first = tp.evaluateServicingLoan({
      ...loan, snapshotDate: handDay,
      deposits: loan.deposits.filter((d) => d.effectiveDate <= handDay),
      changes: loan.changes.filter((c) => c.effectiveDate <= handDay),
    });
    return tp.evaluateServicingLoan({
      ...loan, snapshotDate: snapDay, opening: first.closingSnapshot,
      deposits: loan.deposits.filter((d) => d.effectiveDate > handDay && d.effectiveDate <= snapDay),
      changes: loan.changes.filter((c) => c.effectiveDate > handDay && c.effectiveDate <= snapDay),
      certify: true,
    });
  };
  const dsi378 = hand378(
    make378('DAILY_SIMPLE_INTEREST', 'WAIVED', [
      { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
      { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88_849 },
      { id: 'P3', effectiveDate: '2026-04-04', amountCents: 88_849 },
      { id: 'P4', effectiveDate: '2026-04-19', amountCents: 88_849 },
    ]),
    '2026-04-10', '2026-05-15',
  );
  assert.equal(dsi378.summary.payoffQuoteCents, 682_749);
  assert.ok(dsi378.warnings.some((w) => w.code === 'SKIP_ALREADY_PAID'));
  assert.equal(dsi378.certificate.status, 'CERTIFIED');
  const mob378 = hand378(
    make378('MONTHLY_ON_BALANCE', 'WAIVED', [
      { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
      { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88_849 },
      { id: 'P3', effectiveDate: '2026-04-01', amountCents: 88_849 },
      { id: 'P4', effectiveDate: '2026-04-19', amountCents: 50_000 },
    ], { partialMonths: 'BY_DAYS' }),
    '2026-04-24', '2026-05-10',
  );
  assert.equal(mob378.summary.payoffQuoteCents, 713_213);
  assert.equal(mob378.summary.totalPastDueCents, 0);
  assert.equal(mob378.certificate.status, 'CERTIFIED');
});
