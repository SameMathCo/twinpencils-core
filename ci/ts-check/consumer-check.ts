import {
  FEE_LEDGER_VERSION,
  FIXED_MONTHLY_VERSION,
  TRANSACTION_LOG_VERSION,
  VALIDATION_RESULT_VERSION,
  PROOF_CERTIFICATE_VERSION,
  BUILT_IN_FEE_CATALOG,
  mergeFeeRules,
  isCoreReady,
  init,
  initSync,
  coreVersion,
  calculateFixedMonthly,
  calculateLoanSchedule,
  validateTransactionLog,
  verifyLoan,
  verifyPortfolio,
  explainLoanDifferences,
  explainPortfolioDifferences,
  replayFeeLedger,
  compareFeeLedger,
  compareCalendars,
  compareRoundingModes,
  simulateRoundingLifecycle,
  inferRoundingPolicy,
  evaluatePaymentTiming,
  inferPaymentTiming,
  checkCalendarAdditivity,
  calculatePayoffQuote,
  replayDsiLoan,
  evaluateDsiThreeView,
  evaluateServicingLoan,
  evaluateServicingPortfolio,
  generatePayoffSchedule,
  compareInterestMethods,
  certifyServicingLoan,
  monthEndTotals,
  monthEndPortfolioTotals,
  splitBetweenOwners,
  findModificationTerms,
  type FixedMonthlyInput,
  type FixedMonthlySchedule,
  type FixedMonthlyError,
  type TransactionLogResult,
  type TransactionLogChange,
  type LoanCase,
  type ServicingVerifyCase,
  type FeeLedgerInput,
  type FeeLedgerResult,
  type TimingEvaluationInput,
  type HolidayCalendar,
  type RefundMode,
  type OriginationFeeRebateMethod,
  type DsiInterestRoundingRule,
  type DsiInput,
  type DsiReamortInput,
  type ServicingLoanInput,
  type ServicingReportSection,
  type CompareInterestMethodsInput,
  type CompareInterestMethodsReport,
  type DatedFeeKind,
  type PartialMonthMode,
  type PartialMonthRule,
  type ProofCertificateV1,
  type MonthEndTotalsReport,
  type MonthEndPortfolioTotalsReport,
  type SplitBetweenOwnersReport,
  type FindModificationTermsReport,
} from '@samemathco/twinpencils-core';

import type { InitInput, SyncInitInput } from '@samemathco/twinpencils-core/wasm';

async function checkAllApiTypes(bytes: Uint8Array, wasmMod: WebAssembly.Module): Promise<void> {
  const ready: boolean = isCoreReady();
  const initIn: InitInput = bytes;
  const syncIn: SyncInitInput = wasmMod;
  await init(initIn);
  initSync(syncIn);
  const ver: string = coreVersion();
  void [ready, ver];

  const v1: 'fee-ledger.v1' = FEE_LEDGER_VERSION;
  const v2: 'fixed-monthly.v1' = FIXED_MONTHLY_VERSION;
  const v3: 'transaction-log.v1' = TRANSACTION_LOG_VERSION;
  const v4: 'validation-result.v1' = VALIDATION_RESULT_VERSION;
  const v5: 'proof-certificate.v1' = PROOF_CERTIFICATE_VERSION;
  void [v1, v2, v3, v4, v5];

  const fmIn: FixedMonthlyInput = {
    version: 'fixed-monthly.v1',
    currency: 'USD',
    dayCount: '30E/360',
    rounding: 'HALF_EVEN',
    startDate: '2024-01-01',
    principalCents: 100_000,
    annualRateBps: 1200,
    termMonths: 3,
  };
  const fmOut: FixedMonthlySchedule | FixedMonthlyError = calculateFixedMonthly(fmIn);
  if (fmOut.ok) {
    const p: number = fmOut.regularPaymentCents;
    const c: number = fmOut.schedule[0].closingCents;
    void [p, c];
  } else {
    const code: string = fmOut.error.code;
    void code;
  }

  const sched: FixedMonthlySchedule = calculateLoanSchedule('2025-01-01', 1_200_000, 1200, 12);
  void sched.totalInterestCents;

  const txRes: TransactionLogResult = validateTransactionLog({}, {});
  if (txRes.status === 'CALCULATED') {
    const orig: number = txRes.originalPaymentCents;
    const bal: number = txRes.asOfBalanceCents;
    const ch: TransactionLogChange | null = txRes.change;
    if (ch !== null) {
      const reg: number = ch.regularPaymentCents;
      // @ts-expect-error recastPaymentCents was removed in favor of regularPaymentCents
      const badRecast = ch.recastPaymentCents;
      void [reg, badRecast];
    }
    // @ts-expect-error regularPaymentCents does not exist on TransactionLogResult (use originalPaymentCents)
    const badReg = txRes.regularPaymentCents;
    // @ts-expect-error appliedCount does not exist on TransactionLogResult
    const badCount = txRes.appliedCount;
    void [orig, bal, badReg, badCount];
  } else {
    const code: string = txRes.code;
    const at: number = txRes.at;
    void [code, at];
  }

  const loanCase: LoanCase = {
    loan: {
      id: 'L1',
      loanAmount: 1000,
      annualInterestRate: 0.12,
      term: 3,
      startDate: '2024-01-01',
      payments: [{ id: 'P1', date: '2024-02-01', amount: 340.02 }],
    },
    reported: { P1: { interest: 10, fees: 0, principal: 330.02, balance: 669.98 } },
  };
  const vl = verifyLoan(loanCase, '2024-02-01');
  const vp = verifyPortfolio([loanCase], '2024-02-01');
  const el = explainLoanDifferences(loanCase, '2024-02-01');
  const ep = explainPortfolioDifferences([loanCase], '2024-02-01');
  const pctCase: LoanCase = {
    loan: {
      id: 'L2',
      loanAmount: 1000,
      annualRatePct: 12,
      term: 3,
      startDate: '2024-01-01',
      billingModel: 'MONTHLY_ON_BALANCE',
      firstDueDate: '2024-02-28',
      dueDates: ['2024-02-28'],
      dueDateOverrides: [{ period: 1, dueDate: '2024-02-28', reason: 'long first' }],
      payments: [{ id: 'X', date: '2024-01-20', amount: 100, principalOnly: true }],
    },
    reported: {},
  };
  void [vl.endingBalanceDelta, vp.flagged, el.primaryCause, ep.causeGroups, pctCase];

  const rules = mergeFeeRules([...BUILT_IN_FEE_CATALOG]);
  const feeIn: FeeLedgerInput = {
    version: 'fee-ledger.v1',
    loanId: 'F1',
    asOf: '2025-03-01',
    contract: {
      startDate: '2025-01-01',
      principalCents: 100_000,
      annualRateBps: 1200,
      termMonths: 3,
      waterfall: 'INTEREST_FEES_PRINCIPAL',
      feeRules: rules,
    },
    events: [{ id: 'E1', sequence: 1, effectiveDate: '2025-02-01', period: 1, type: 'payment', amountCents: 34_002 }],
  };
  const feeOut: FeeLedgerResult = replayFeeLedger(feeIn);
  const feeCmp = compareFeeLedger(feeOut);
  void feeCmp.status;

  const cal = compareCalendars('2024-01-01', '2024-02-01', 100_000, 1200, 'ROUND_HALF_EVEN');
  const add = checkCalendarAdditivity('2024-01-01', '2024-01-15', '2024-02-01');
  const po = calculatePayoffQuote(3_660_000, 1000, '2024-01-01', '2024-02-01', 'ACTUAL_ACTUAL', 'ROUND_HALF_EVEN', 2500);
  const rc = compareRoundingModes('2.505', 2);
  const rs = simulateRoundingLifecycle({
    principalCents: 100_000,
    annualRateBps: 777,
    termMonths: 6,
    mode: 'ROUND_HALF_EVEN',
    residuePolicy: 'SWALLOWED',
    contractPaymentCents: 17_050,
  });
  const ri = inferRoundingPolicy(100_000, 777, 6, [648], undefined, 17_050);
  void [cal.actualDays, add.rows, po.totalPayoffCents, rc.rows, rs.totalInterestCents, ri.diagnosis];

  const tIn: TimingEvaluationInput = {
    originationDate: '2025-07-01',
    periodEndDate: '2025-08-01',
    paymentCapturedAt: '2025-07-03T18:30:00-05:00',
    principalCents: 1_000_000,
    paymentAmountCents: 500_000,
    annualRateBps: 1200,
    cutoffHour: 17,
    cutoffMinute: 0,
    accrualStart: 'DAY0_INCLUSIVE_HALF_OPEN',
  };
  const tOut = evaluatePaymentTiming(tIn);
  const tInf = inferPaymentTiming(tIn, 1000);
  void [tOut.outcomes, tInf.exactMatches];

  const keepRule: DsiInterestRoundingRule = 'KEEP_FRACTION';
  const refundMode: RefundMode = 'CASH_REFUND';
  const rebateMethod: OriginationFeeRebateMethod = 'PRO_RATA_TIME';
  const dsiIn: DsiInput = {
    startDate: '2025-01-01',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_EVEN',
    interestRoundingRule: keepRule,
    firstDueDate: '2025-02-28',
    dueDates: ['2025-02-28'],
    dueDateOverrides: [{ period: 1, dueDate: '2025-02-28' }],
    payments: [{ id: 'P1', date: '2025-02-01', amountCents: 90_000, principalOnly: true }],
  };
  const dsiOut = replayDsiLoan(dsiIn);
  const dsi3In: DsiReamortInput = {
    startDate: '2025-01-01',
    asOfDate: '2025-03-01',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    termMonths: 6,
    convention: 'ACTUAL_365',
    roundingMode: 'ROUND_HALF_EVEN',
  };
  const dsi3Out = evaluateDsiThreeView(dsi3In);
  void [dsiOut.payoffAsOfCents, dsi3Out.rows];

  const feeKind: DatedFeeKind = 'RETURNED_PAYMENT';
  const partialMode: PartialMonthMode = 'BY_DAYS';
  const partialRule: PartialMonthRule = { periodLength: partialMode, extraPrincipal: 'WHOLE' };
  const servIn: ServicingLoanInput = {
    id: 'SRV-1',
    name: 'TS Check',
    startDate: '2025-01-01',
    snapshotDate: '2025-03-01',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    termMonths: 12,
    billingModel: 'MONTHLY_ON_BALANCE',
    allocationStrategy: 'FIFO',
    convention: 'THIRTY_360',
    roundingMode: 'ROUND_HALF_EVEN',
    partialMonths: partialRule,
    creditUnusedDaysOnPayoff: true,
    interestRoundingRule: 'WITHIN_BILLING_PERIOD',
    originationFeeRebateMethod: rebateMethod,
    rateOverrides: [{ effectiveDate: '2025-02-15', annualRatePct: 5.5, ignoreFloor: true, ignoreCap: false }],
    balanceModifications: [{ id: 'BM1', effectiveDate: '2025-02-20', amountCents: 10_000, plannedAtOrigination: true }],
    lateFeeRule: {
      graceDays: 10,
      extendGraceToBusinessDay: true,
      holidayCalendar: 'FEDERAL_RESERVE',
      customHolidays: ['2025-02-14'],
      calculation: { mode: 'FLAT_CENTS', flatCents: 1500 },
    },
    fees: [{ id: 'F1', effectiveDate: '2025-02-10', amountCents: 1500, kind: feeKind }],
    changes: [
      { type: 'DUE_DATE', id: 'DD1', effectiveDate: '2025-01-15', dueDate: '2025-02-01', newDueDate: '2025-02-28', dueDay: 31 },
      { type: 'RATE', id: 'RC1', effectiveDate: '2025-02-01', annualRatePct: 5.0, ignoreFloor: true, ignoreCap: false },
      { type: 'FREQUENCY', id: 'FQ1', effectiveDate: '2025-03-01', paymentFrequency: 'BI_WEEKLY', firstDueDate: '2025-03-15', payment: 'RECALCULATE' },
    ],
    deposits: [{
      id: 'D1',
      effectiveDate: '2025-02-01',
      amountCents: 88_849,
      earlyPaymentWindowDays: 10,
      extraPrincipalRule: 'BY_DAYS',
      refunds: [{ id: 'RF1', effectiveDate: '2025-02-15', amountCents: 500, mode: refundMode }],
    }],
  };
  const servOut = evaluateServicingLoan(servIn);
  const servBatch = evaluateServicingPortfolio([servIn]);
  const poSched = generatePayoffSchedule(servIn, '2025-03-01', '2025-03-05');
  const cmpIn: CompareInterestMethodsInput = {
    loan: { startDate: '2025-01-01', principalCents: 1_000_000, annualRateBps: 1200, termMonths: 12 },
    a: { billingModel: 'MONTHLY_ON_BALANCE', convention: 'ACTUAL_365', partialMonths: { periodLength: 'BY_DAYS', extraPrincipal: 'WHOLE' } },
    b: { billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_365' },
    closeOn: '2025-06-01',
  };
  const cmpOut: CompareInterestMethodsReport = compareInterestMethods(cmpIn);
  const cert: ProofCertificateV1 = certifyServicingLoan(servIn);
  const held: string | null | undefined = servOut.depositTraces[0]?.heldUntilDueDate;
  const projDate: string | null | undefined = servOut.summary.projectedPayoffDate;
  const unusedCredit: number = servOut.summary.unusedInterestCreditCents;
  const heldEarly: number = servOut.summary.heldEarlyPaymentsCents;
  const curPmt: number = servOut.summary.currentPaymentCents;
  const unearned: number = servOut.summary.unearnedInterestPaidCents;
  const setAside: number = servOut.summary.setAsideCents;
  const origRebate: number = servOut.summary.originationFeeRebateCents;
  const accruedSince: number | undefined = servOut.closingSnapshot?.accruedSinceDueDateCents;
  const carryNum: string | undefined = servOut.closingSnapshot?.accrualCarryExactNum;
  const snapDueDay: number | undefined = servOut.closingSnapshot?.dueDay;
  const sections: ServicingReportSection[] = ['SUMMARY', 'HIGHLIGHTS'];
  const batchProj = evaluateServicingPortfolio([servIn], { include: sections });
  const holCal: HolidayCalendar = 'FEDERAL_OFFICE_OPM';
  const timingOpm = evaluatePaymentTiming({ ...tIn, convention: 'ACTUAL_365', holidayCalendar: holCal, annualRatePct: 11.987 });
  const svCase: ServicingVerifyCase = {
    servicingLoan: servIn,
    posted: [{ depositId: 'D1', feesCents: 0, interestCents: 10000, principalCents: 78849 }],
  };
  const svOut = verifyLoan(svCase, '2025-03-01');
  const me: MonthEndTotalsReport = monthEndTotals({ loan: servIn, from: '2025-02-01', through: '2025-02-28' });
  const mep: MonthEndPortfolioTotalsReport = monthEndPortfolioTotals({ loans: [servIn], from: '2025-02-01', through: '2025-02-28' });
  const split: SplitBetweenOwnersReport = splitBetweenOwners({
    report: servOut,
    owners: [{ id: 'O1', shareBps: 6000 }, { id: 'O2', shareBps: 4000 }],
  });
  const modTerms: FindModificationTermsReport = findModificationTerms({
    loan: servIn,
    effectiveDate: '2025-03-01',
    firstDueDate: '2025-04-01',
    targetPaymentCents: 50_000,
    minAnnualRatePct: 6,
    maxAddedPayments: 12,
    maxSetAsideCents: 100_000,
  });
  const subBpCal = compareCalendars('2024-01-01', '2024-02-01', 100_000, 0, 'ROUND_HALF_UP', 11.987);
  const subBpInf = inferRoundingPolicy(1_200_000, 0, 24, [11987], 11.987);
  const subBpPo = calculatePayoffQuote(1_000_000, 0, '2024-01-01', '2024-02-01', 'ACTUAL_365', 'ROUND_HALF_UP', 0, 11.987);
  const subBpSched = calculateLoanSchedule('2025-01-01', 1_200_000, 0, 24, 11.987);
  void [
    servOut.tila.annualPercentageRateBps, servOut.warnings, servOut.lateFees, servOut.modifications,
    servBatch.succeeded, servBatch.totals.remainingPrincipalCents, batchProj.totals.loanCount,
    poSched.days, cmpOut.totalInterestDiffCents, cert.allInvariantsProved, cert.warningCount,
    held, projDate, unusedCredit, heldEarly, curPmt, unearned, setAside, origRebate, accruedSince, carryNum, snapDueDay,
    timingOpm.outcomes, svOut.endingBalanceDelta, me.principal.closingCents, mep.succeeded,
    split.ownerTotals, modTerms.reachedTarget, subBpCal.actualDays, subBpInf.diagnosis, subBpPo.totalPayoffCents, subBpSched.regularPaymentCents,
  ];
}

void checkAllApiTypes;
