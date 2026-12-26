import assert from 'node:assert/strict';

export function runRegressionsV11ToV16(ctx) {
  const { core, rawWasm, args, MAX_MONETARY_CENTS, AUDIT_34T_CENTS, MAX_SAFE, expectThrows, expectThrowsMatching, pass } = ctx;
  // 3h. v0.11.0 regressions: #148, #149 (incl. verifyLoan parity), #147, Small #2/#11/#21/#22/#23, Missing #2-#8
  {
    const base148 = {
      id: 'V11-148',
      name: 'V11-148',
      startDate: '2026-01-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
    };
    const expected148 = {
      DAILY_SIMPLE_INTEREST: 33_937,
      MONTHLY_ON_BALANCE: 33_936,
      AMORTIZED: 39_093,
    };
    for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const bills = core.evaluateServicingLoan({ ...base148, billingModel, snapshotDate: '2026-01-01', deposits: [] }).bills;
      const deps = bills.slice(0, 8).map((b, i) => ({ id: `p${i + 1}`, effectiveDate: b.dueDate, amountCents: b.totalDueCents }));
      deps.push({ id: 'io', effectiveDate: '2027-01-20', amountCents: 50_000, applyTo: ['INTEREST'] });
      const r = core.evaluateServicingLoan({ ...base148, billingModel, snapshotDate: '2027-01-20', deposits: deps });
      assert.equal(r.summary.unallocatedOverpaymentCents, expected148[billingModel], `#148 ${billingModel} overpay`);
      assert.equal(core.certifyServicingLoan({ ...base148, billingModel, snapshotDate: '2027-01-20', deposits: deps }).status, 'CERTIFIED', `#148 ${billingModel} cert1`);
      deps.push({ id: 'rest', effectiveDate: '2027-01-20', amountCents: r.summary.payoffQuoteCents });
      const r2 = core.evaluateServicingLoan({ ...base148, billingModel, snapshotDate: '2027-01-20', deposits: deps });
      assert.equal(r2.summary.payoffQuoteCents, 0, `#148 ${billingModel} rest payoff`);
      assert.equal(r2.summary.unallocatedOverpaymentCents, expected148[billingModel], `#148 ${billingModel} rest overpay`);
      assert.equal(core.certifyServicingLoan({ ...base148, billingModel, snapshotDate: '2027-01-20', deposits: deps }).status, 'CERTIFIED', `#148 ${billingModel} cert2`);
    }
    pass();

    // #149: MOB overdue + next bill same day (1-pmt and 2-pmt), late >= on-time, verifyLoan parity
    const bill149 = 88_849;
    const pay149 = (effectiveDate, amountCents = bill149, id = effectiveDate) => ({ id, effectiveDate, amountCents });
    const mobCases149 = [
      ['on-time', [pay149('2026-04-01'), pay149('2026-05-01')]],
      ['two-04-29', [pay149('2026-04-29', bill149, 'april'), pay149('2026-04-29', bill149, 'may')]],
      ['one-04-29', [pay149('2026-04-29', 2 * bill149, 'both')]],
      ['split-days', [pay149('2026-04-28'), pay149('2026-04-29')]],
    ];
    for (const [label, mid] of mobCases149) {
      const loan149 = {
        ...base148,
        id: `V11-149-${label}`,
        billingModel: 'MONTHLY_ON_BALANCE',
        snapshotDate: '2026-06-01',
        deposits: [pay149('2026-02-01'), pay149('2026-03-01'), ...mid, pay149('2026-06-01')],
      };
      const r = core.evaluateServicingLoan(loan149);
      assert.equal(r.summary.totalPaidInterestCents, 42_036, `#149 ${label} interest`);
      assert.equal(core.certifyServicingLoan(loan149).status, 'CERTIFIED', `#149 ${label} cert`);
      const posted = r.depositTraces.map((t) => ({
        depositId: t.depositId,
        feesCents: t.allocatedFeesCents,
        interestCents: t.allocatedInterestCents,
        principalCents: t.allocatedPrincipalCents,
        balanceCents: t.loanPrincipalAfterCents,
      }));
      const vl = core.verifyLoan({ servicingLoan: loan149, posted }, '2026-06-01');
      assert.equal(vl.endingBalanceDelta, 0, `#149 ${label} verifyLoan endingBalanceDelta`);
      assert.equal(vl.firstDifference, undefined, `#149 ${label} verifyLoan firstDifference`);
    }
    pass();

    // #147: Forward CASH_REFUND (default), isAdhocRefund, BACKDATED_REVERSAL
    const paid3 = ['2026-02-01', '2026-03-01', '2026-04-01'].map((d, i) => ({ id: `p${i}`, effectiveDate: d, amountCents: 88_849 }));
    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const rA = core.evaluateServicingLoan({
        ...base148,
        id: `V11-147-${bm}`,
        billingModel: bm,
        snapshotDate: '2026-07-01',
        deposits: [
          ...paid3,
          { id: 'big', effectiveDate: '2026-05-01', amountCents: 768_691, refunds: [{ id: 'rf1', effectiveDate: '2026-07-01', amountCents: 700_000 }] },
        ],
      });
      assert.equal(rA.summary.payoffQuoteCents, 700_000, `#147 A ${bm} payoff`);
      assert.equal(rA.highlights.daysPastDue, 0, `#147 A ${bm} not late`);
      assert.equal(core.certifyServicingLoan({
        ...base148,
        id: `V11-147-${bm}`,
        billingModel: bm,
        snapshotDate: '2026-07-01',
        deposits: [
          ...paid3,
          { id: 'big', effectiveDate: '2026-05-01', amountCents: 768_691, refunds: [{ id: 'rf1', effectiveDate: '2026-07-01', amountCents: 700_000 }] },
        ],
      }).status, 'CERTIFIED', `#147 A ${bm} cert`);
    }
    const rAdhoc = core.evaluateServicingLoan({
      ...base148,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      snapshotDate: '2026-07-01',
      deposits: [
        ...paid3,
        { id: 'big', effectiveDate: '2026-05-01', amountCents: 768_691 },
        { id: 'adhoc', effectiveDate: '2026-07-01', amountCents: 700_000, isAdhocRefund: true },
      ],
    });
    assert.equal(rAdhoc.summary.payoffQuoteCents, 700_000, '#147 isAdhocRefund payoff');
    assert.equal(rAdhoc.summary.totalRefundedCents, 700_000, '#147 isAdhocRefund refunded');
    const rBack = core.evaluateServicingLoan({
      ...base148,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      snapshotDate: '2026-07-01',
      deposits: [
        ...paid3,
        { id: 'big', effectiveDate: '2026-05-01', amountCents: 768_691, refunds: [{ id: 'rf1', effectiveDate: '2026-07-01', amountCents: 700_000, mode: 'BACKDATED_REVERSAL' }] },
      ],
    });
    assert.equal(rBack.summary.payoffQuoteCents, 714_000, '#147 BACKDATED_REVERSAL payoff');
    pass();

    // #145 Small #2, #11, #21, #22, #23 + Missing #2-#8
    const rSmall2 = core.evaluateServicingLoan({
      ...base148,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-04-02',
      deposits: paid3,
      balanceModifications: [{ id: 'a', effectiveDate: '2026-04-01', amountCents: 500_000 }],
    });
    assert.equal(rSmall2.bills[2].totalDueCents, 88_849, '#145 Small #2 due-date advance rolls to next bill');
    assert.equal(rSmall2.summary.totalPastDueCents, 0, '#145 Small #2 no false past due');
    const port11 = core.evaluateServicingPortfolio([{ ...base148, billingModel: 'AMORTIZED', snapshotDate: '2026-04-16', deposits: paid3 }], { include: ['SUMMARY'] });
    const item11 = port11.items[0].report;
    assert.equal(Object.prototype.hasOwnProperty.call(item11, 'bills'), false, '#145 Small #11 omits bills key');
    assert.equal(Object.prototype.hasOwnProperty.call(item11, 'tila'), false, '#145 Small #11 omits tila key');
    assert.equal(Object.prototype.hasOwnProperty.call(item11, 'closingSnapshot'), false, '#145 Small #11 omits closingSnapshot key');
    expectThrows('#145 Small #21 duplicate due date rejected', () =>
      core.evaluateServicingLoan({
        ...base148,
        billingModel: 'MONTHLY_ON_BALANCE',
        startDate: '2025-10-31',
        principalCents: 600_000,
        snapshotDate: '2026-01-03',
        dueDateOverrides: [{ period: 3, dueDate: '2026-02-28' }],
      }),
    );
    const eight22 = Array.from({ length: 8 }, (_, i) => ({ id: `e${i}`, effectiveDate: `2026-${String(i + 2).padStart(2, '0')}-01`, amountCents: 88_849 }));
    const r22a = core.evaluateServicingLoan({ ...base148, billingModel: 'MONTHLY_ON_BALANCE', snapshotDate: '2027-01-30', deposits: eight22 });
    const r22b = core.evaluateServicingLoan({ ...base148, billingModel: 'MONTHLY_ON_BALANCE', snapshotDate: '2027-01-30', deposits: [...eight22, { id: 'f', effectiveDate: '2027-01-20', amountCents: 50_000, applyTo: ['FEES'] }] });
    assert.equal(r22b.summary.accruedInterestToSnapshotCents, r22a.summary.accruedInterestToSnapshotCents, '#145 Small #22');
    const r23 = core.evaluateServicingLoan({
      ...base148,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-04-20',
      feesCountTowardDelinquency: true,
      perTermFees: Array.from({ length: 12 }, (_, i) => ({ period: i + 1, feeCents: 1500, label: 'Service charge' })),
      deposits: [...paid3.map((p) => ({ ...p, amountCents: 90_349 })), { id: 'f', effectiveDate: '2026-04-15', amountCents: 5000, applyTo: ['FEES'] }],
    });
    assert.equal(r23.depositTraces.at(-1).allocatedFeesCents, 0, '#145 Small #23');
    assert.equal(r23.summary.unallocatedOverpaymentCents, 5000, '#145 Small #23 excess');
    // Missing #4 originationFeeRebateMethod & #5 FREQUENCY & #8 KEEP_FRACTION & inferRoundingPolicy 6th arg
    const rReb = core.evaluateServicingLoan({
      ...base148,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      snapshotDate: '2026-04-01',
      originationFeeCents: 36_000,
      originationFeeRebateMethod: 'PRO_RATA_TIME',
      deposits: [...paid3.slice(0, 2), { id: 'po', effectiveDate: '2026-04-01', amountCents: 1_100_000 }],
    });
    assert.ok(rReb.summary.originationFeeRebateCents > 0, '#145 Missing #4 rebate > 0');
    const rFreq = core.certifyServicingLoan({
      ...base148,
      billingModel: 'AMORTIZED',
      snapshotDate: '2026-04-16',
      deposits: paid3.slice(0, 2),
      changes: [{ id: 'fq', type: 'FREQUENCY', effectiveDate: '2026-03-15', paymentFrequency: 'BI_WEEKLY', firstDueDate: '2026-04-01', payment: 'RECALCULATE' }],
    });
    assert.equal(rFreq.status, 'CERTIFIED', '#145 Missing #5 FREQUENCY cert');
    const keepDeps = Array.from({ length: 24 }, (_, i) => ({
      id: `m${i}`,
      effectiveDate: new Date(Date.UTC(2024, i + 1, 1)).toISOString().slice(0, 10),
      amountCents: 5000,
    }));
    const rKeep0 = core.evaluateServicingLoan({
      ...base148,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      convention: 'ACTUAL_365',
      startDate: '2024-01-01',
      snapshotDate: '2026-01-01',
      principalCents: 3_342_786,
      annualRatePct: 12.7,
      termMonths: 60,
      interestRoundingRule: 'KEEP_FRACTION',
      deposits: [],
    });
    const rKeep24 = core.evaluateServicingLoan({
      ...base148,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      convention: 'ACTUAL_365',
      startDate: '2024-01-01',
      snapshotDate: '2026-01-01',
      principalCents: 3_342_786,
      annualRatePct: 12.7,
      termMonths: 60,
      interestRoundingRule: 'KEEP_FRACTION',
      deposits: keepDeps,
    });
    assert.equal(rKeep24.summary.payoffQuoteCents + 24 * 5000, rKeep0.summary.payoffQuoteCents, '#145 Missing #8 KEEP_FRACTION 0-cent drift');
    const rInf = core.inferRoundingPolicy(1_000_000, 1200, 12, [10_000], undefined, 88_849);
    assert.ok(rInf.exactMatches.length > 0, '#145 Missing #7 inferRoundingPolicy 6th arg');
    pass();

    // #150: Unused interest credit must count at payoff across all 3 models (interestAdjustments & FORGIVE),
    // and AMORTIZED same-day interestAdjustments must apply before deposits per CALCULATION_SPEC steps 5 & 6.
    const base150 = {
      id: 'i150',
      name: 'simple',
      startDate: '2026-01-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
    };
    for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      for (const [kind, extra] of [
        ['interestAdjustments', { interestAdjustments: [{ id: 'cr', effectiveDate: '2026-01-20', amountCents: -15_000 }] }],
        ['FORGIVE', { changes: [{ type: 'FORGIVE', id: 'fg', effectiveDate: '2026-01-20', interestCents: 15_000 }] }],
      ]) {
        const q150 = core.evaluateServicingLoan({ ...base150, billingModel, snapshotDate: '2026-01-25', ...extra });
        assert.equal(q150.summary.payoffQuoteCents, 993_000, `#150 ${billingModel} ${kind} quote`);
        assert.equal(q150.summary.unusedInterestCreditCents, 7_000, `#150 ${billingModel} ${kind} unused credit`);
        assert.equal(core.certifyServicingLoan({ ...base150, billingModel, snapshotDate: '2026-01-25', ...extra }).status, 'CERTIFIED', `#150 ${billingModel} ${kind} quote cert`);
        for (const [amt, over] of [[993_000, 0], [1_000_000, 7_000], [1_010_000, 17_000], [1_050_000, 57_000]]) {
          const pLoan = { ...base150, billingModel, snapshotDate: '2026-01-26', deposits: [{ id: 'p', effectiveDate: '2026-01-25', amountCents: amt }], ...extra };
          const pRep = core.evaluateServicingLoan(pLoan);
          assert.equal(pRep.summary.payoffQuoteCents, 0, `#150 ${billingModel} ${kind} pay ${amt}`);
          assert.equal(pRep.summary.unallocatedOverpaymentCents, over, `#150 ${billingModel} ${kind} over ${amt}`);
          assert.equal(core.certifyServicingLoan(pLoan).status, 'CERTIFIED', `#150 ${billingModel} ${kind} pay ${amt} cert`);
        }
      }
      for (const [day, dayBefore, amt] of [['2026-02-01', '2026-01-31', 88_849], ['2026-01-25', '2026-01-24', 1_000_000]]) {
        const same = core.evaluateServicingLoan({
          ...base150, billingModel, snapshotDate: day,
          deposits: [{ id: 'p', effectiveDate: day, amountCents: amt }],
          interestAdjustments: [{ id: 'cr', effectiveDate: day, amountCents: -15_000 }],
        });
        const before = core.evaluateServicingLoan({
          ...base150, billingModel, snapshotDate: day,
          deposits: [{ id: 'p', effectiveDate: day, amountCents: amt }],
          interestAdjustments: [{ id: 'cr', effectiveDate: dayBefore, amountCents: -15_000 }],
        });
        assert.equal(same.summary.payoffQuoteCents, before.summary.payoffQuoteCents, `#150 same-day ${billingModel} ${day}`);
      }
      const post150 = core.evaluateServicingLoan({
        ...base150, billingModel, snapshotDate: '2026-01-27',
        deposits: [{ id: 'p', effectiveDate: '2026-01-25', amountCents: 1_008_000 }],
        interestAdjustments: [{ id: 'cr', effectiveDate: '2026-01-26', amountCents: -15_000 }],
      });
      assert.deepEqual(post150.warnings.map((w) => w.code), ['POST_PAYOFF_INTEREST_CREDIT'], `#150 post-payoff warn ${billingModel}`);
    }
    const everyday150 = {
      id: 'everyday',
      name: 'everyday',
      startDate: '2025-09-15',
      snapshotDate: '2026-02-27',
      principalCents: 1_420_000,
      annualRatePct: 13.49,
      termMonths: 48,
      contractPaymentCents: 38_441,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      allocationStrategy: 'FIFO',
      convention: 'ACTUAL_365',
      roundingMode: 'ROUND_HALF_UP',
      deposits: ['2025-10-15', '2025-11-15', '2025-12-15', '2026-01-15', '2026-02-15'].map((effectiveDate, i) => ({
        id: `p${i}`, effectiveDate, amountCents: 38_441,
      })),
      interestAdjustments: [{ id: 'cr', effectiveDate: '2026-02-20', amountCents: -15_744 }],
    };
    assert.equal(core.evaluateServicingLoan(everyday150).summary.payoffQuoteCents, 1_305_501 + 5_790 - 15_744, '#150 everyday refinance');
    assert.equal(core.certifyServicingLoan(everyday150).status, 'CERTIFIED', '#150 everyday refinance cert');
    pass();
  }

  // Issue #153 WASM regressions: post-payoff refunds across all 3 models (Parts A, B, C, D)
  {
    const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
    const base153 = {
      id: 'iss153',
      name: 'iss153',
      startDate: '2026-01-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      allocationStrategy: 'FIFO',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
    };
    const bill153 = 88_849;
    const four153 = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01'].map((d) => ({
      id: d, effectiveDate: d, amountCents: bill153,
    }));
    for (const model of MODELS) {
      const q = core.evaluateServicingLoan({ ...base153, billingModel: model, snapshotDate: '2026-05-15', deposits: four153 }).summary.payoffQuoteCents;
      // Part A: extra AutoPay held, refund recorded on payoff -> loan stays paid off
      const partA = core.evaluateServicingLoan({
        ...base153,
        billingModel: model,
        snapshotDate: '2026-07-15',
        deposits: [
          ...four153,
          { id: 'payoff', effectiveDate: '2026-05-15', amountCents: q, refunds: [{ id: 'back', effectiveDate: '2026-06-20', amountCents: bill153 }] },
          { id: 'autopay', effectiveDate: '2026-06-01', amountCents: bill153 },
        ],
      });
      assert.equal(partA.summary.payoffQuoteCents, 0, `#153 Part A ${model} payoff`);
      assert.equal(partA.summary.unallocatedOverpaymentCents, 0, `#153 Part A ${model} held`);
      assert.equal(partA.highlights.isPaidInFull, true, `#153 Part A ${model} paid in full`);
      // Part C: $700 refunded on June 20 -> $702.57 on July 1 in every model
      const partC = core.evaluateServicingLoan({
        ...base153,
        billingModel: model,
        snapshotDate: '2026-07-01',
        deposits: [
          ...four153,
          { id: 'payoff', effectiveDate: '2026-05-15', amountCents: q, refunds: [{ id: 'back', effectiveDate: '2026-06-20', amountCents: 70_000 }] },
        ],
      });
      assert.equal(partC.summary.payoffQuoteCents, 70_257, `#153 Part C ${model}`);
      // Part D: every bill obeys totalDueCents - totalPaidCents === remainingDueCents
      const dTerms = { ...base153, billingModel: model, startDate: '2025-01-01', principalCents: 350_000, annualRatePct: 11, termMonths: 4, convention: 'ACTUAL_365', contractPaymentCents: 141_389 };
      const dTwo = [{ id: 'feb', effectiveDate: '2025-02-04', amountCents: 97_558 }, { id: 'mar', effectiveDate: '2025-03-11', amountCents: 206_428 }];
      const dQ = core.evaluateServicingLoan({ ...dTerms, snapshotDate: '2025-04-16', deposits: dTwo }).summary.payoffQuoteCents;
      const dIn = { ...dTerms, snapshotDate: '2025-06-10', deposits: [...dTwo, { id: 'payoff', effectiveDate: '2025-04-16', amountCents: dQ, refunds: [{ id: 'back', effectiveDate: '2025-04-18', amountCents: 338 }] }] };
      assert.equal(core.certifyServicingLoan(dIn).status, 'CERTIFIED', `#153 Part D ${model}`);
    }
    // Part B: small refund after payoff keeps borrower current under paid-ahead rule
    const bTerms = { ...base153, billingModel: 'MONTHLY_ON_BALANCE', principalCents: 2_220_000, annualRatePct: 8, termMonths: 24 };
    const bEach = core.evaluateServicingLoan({ ...bTerms, snapshotDate: '2026-01-01', deposits: [] }).bills[0].totalDueCents;
    const bTwo = [{ id: 'feb', effectiveDate: '2026-02-01', amountCents: bEach }, { id: 'mar', effectiveDate: '2026-03-01', amountCents: bEach }];
    const bQ = core.evaluateServicingLoan({ ...bTerms, snapshotDate: '2026-03-21', deposits: bTwo }).summary.payoffQuoteCents;
    const bRep = core.evaluateServicingLoan({ ...bTerms, snapshotDate: '2026-05-11', deposits: [...bTwo, { id: 'payoff', effectiveDate: '2026-03-21', amountCents: bQ, refunds: [{ id: 'back', effectiveDate: '2026-03-25', amountCents: 49_078 }] }] });
    assert.equal(bRep.highlights.daysPastDue, 0, '#153 Part B MOB daysPastDue');
    pass();
  }

  // Issue #154 WASM regressions: lateFeeCreditCents, LATE_FEE_COUNTED_ON_BILL warning, amountsAsked + dueDate + fail-closed validation
  {
    const days154 = ['2026-02-19', '2026-03-19', '2026-04-19', '2026-05-19', '2026-06-14'];
    const base154 = {
      id: 'iss154',
      name: 'iss154',
      startDate: '2026-01-05',
      snapshotDate: '2026-06-17',
      principalCents: 2_000_000,
      annualRatePct: 11.5,
      termMonths: 36,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      convention: 'ACTUAL_365',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      fees: ['2026-02-16', '2026-03-16', '2026-04-16', '2026-05-16'].map((d, i) => ({
        id: `F${i + 1}`, effectiveDate: d, amountCents: 1_500, kind: 'LATE',
      })),
    };
    const bill154 = core.evaluateServicingLoan({ ...base154, fees: [], snapshotDate: '2026-01-05', deposits: [] }).bills[0].totalDueCents;
    const asked154 = [];
    days154.forEach((_, i) => asked154.push((i + 1) * bill154 - asked154.reduce((a, b) => a + b, 0) + (i < 4 ? 1_500 : 0)));
    const rep154 = core.evaluateServicingLoan({
      ...base154,
      deposits: days154.map((d, i) => ({ id: `P${i + 1}`, effectiveDate: d, amountCents: asked154[i] })),
      amountsAsked: [
        ...days154.map((date, i) => ({ date, amountCents: asked154[i] })),
        { date: '2026-02-25', dueDate: '2026-03-05', amountCents: bill154 - 1_500 },
      ],
    });
    assert.equal(rep154.summary.lateFeeCreditCents, 4_500, '#154 summary.lateFeeCreditCents');
    assert.deepEqual(rep154.bills.slice(0, 5).map((b) => b.lateFeeCreditCents), [0, 1_500, 1_500, 1_500, 0], '#154 bills[].lateFeeCreditCents');
    assert.deepEqual(rep154.warnings.filter((w) => w.code === 'LATE_FEE_COUNTED_ON_BILL').map((w) => w.id), ['P2', 'P3', 'P4'], '#154 warning');
    assert.equal(rep154.amountsAsked[0].status, 'MATCHES', '#154 amountsAsked[0]');
    assert.equal(rep154.amountsAsked[1].cause, 'LATE_FEE_COUNTED_ON_BILL', '#154 amountsAsked[1]');
    assert.equal(rep154.amountsAsked[5].cause, 'LATE_FEE_COUNTED_ON_BILL', '#154 statement dueDate');
    assert.throws(
      () => core.evaluateServicingLoan({
        ...base154,
        deposits: [],
        amountsAsked: [{ date: '2026-01-01', amountCents: 100 }],
      }),
      /precedes loan start date/,
    );
    pass();
  }

  // Issue #156 WASM regression: AMORTIZED interestAdjustmentCreditToPrincipal: true honors full credit & certifies
  {
    const base156 = (paid) => ({
      id: 'iss156',
      name: 'iss156',
      startDate: '2026-01-01',
      snapshotDate: '2026-02-01',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      annualRatePct: 12.0,
      termMonths: 12,
      billingModel: 'AMORTIZED',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      deposits: paid ? [{ id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 }] : [],
      interestAdjustmentCreditToPrincipal: true,
      interestAdjustments: [{ id: 'goodwill', effectiveDate: '2026-02-01', amountCents: -50_000 }],
    });
    const r0 = core.evaluateServicingLoan(base156(false));
    const r1 = core.evaluateServicingLoan(base156(true));
    assert.equal(r0.summary.payoffQuoteCents, 960_000, '#156 0-paid payoff');
    assert.equal(r1.summary.payoffQuoteCents, 871_151, '#156 1-paid payoff');
    assert.equal(core.certifyServicingLoan(base156(false)).status, 'CERTIFIED', '#156 0-paid cert');
    assert.equal(core.certifyServicingLoan(base156(true)).status, 'CERTIFIED', '#156 1-paid cert');
    pass();
  }

  // Issue #157 WASM regression: credit covering remaining balance closes loan cleanly (0 owed, 0 DPD, CERTIFIED)
  {
    for (const model of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const loan157 = {
        id: 'iss157',
        name: 'iss157',
        startDate: '2026-01-01',
        snapshotDate: '2026-05-10',
        principalCents: 100_000,
        annualRateBps: 1200,
        annualRatePct: 12.0,
        termMonths: 12,
        billingModel: model,
        convention: 'THIRTY_360',
        roundingMode: 'ROUND_HALF_UP',
        allocationStrategy: 'FIFO',
        deposits: [
          { id: 'P1', effectiveDate: '2026-02-01', amountCents: 98_500 },
        ],
        interestAdjustmentCreditToPrincipal: true,
        interestAdjustments: [{ id: 'CR', effectiveDate: '2026-02-01', amountCents: -4_000 }],
      };
      const rep157 = core.evaluateServicingLoan(loan157);
      assert.equal(rep157.summary.payoffQuoteCents, 0, `#157 ${model} payoff`);
      assert.equal(rep157.highlights.daysPastDue, 0, `#157 ${model} DPD`);
      assert.equal(rep157.highlights.isPaidInFull, true, `#157 ${model} isPaidInFull`);
      assert.equal(core.certifyServicingLoan(loan157).status, 'CERTIFIED', `#157 ${model} cert`);
    }
    pass();
  }

  // Issue #158 WASM regression: mid-month handoff after refund & set-aside keeps exact DPD & payoff & certifies
  {
    const base158 = (model, day, more) => ({
      id: 'iss158',
      name: 'iss158',
      startDate: '2026-01-01',
      snapshotDate: day,
      principalCents: 1_000_000,
      annualRateBps: 1200,
      annualRatePct: 12.0,
      termMonths: 12,
      billingModel: model,
      convention: 'ACTUAL_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      ...more,
    });
    const more158 = {
      deposits: [
        { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849, refunds: [{ id: 'R1', effectiveDate: '2026-02-12', amountCents: 40_000 }] },
      ],
      changes: [{ id: 'SA', type: 'SET_ASIDE', effectiveDate: '2026-02-15', principalCents: 20_000 }],
    };
    for (const model of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
      const snap = core.evaluateServicingLoan(base158(model, '2026-02-20', more158));
      const stays = core.evaluateServicingLoan(base158(model, '2026-03-15', more158));
      const movedIn = base158(model, '2026-03-15', { startDate: '2026-02-20', opening: snap.closingSnapshot, deposits: [] });
      const moved = core.evaluateServicingLoan(movedIn);
      assert.equal(moved.highlights.daysPastDue, stays.highlights.daysPastDue, `#158 ${model} DPD`);
      assert.equal(moved.summary.payoffQuoteCents, stays.summary.payoffQuoteCents, `#158 ${model} payoff`);
      assert.equal(core.certifyServicingLoan(movedIn).status, 'CERTIFIED', `#158 ${model} cert`);
    }
    pass();
  }

  // Issue #159 WASM regression: documented aliases RULE_OF_78 and REVERSAL accepted & CERTIFIED
  {
    const loan159 = {
      id: 'iss159',
      name: 'iss159',
      startDate: '2026-01-01',
      snapshotDate: '2026-03-01',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      termMonths: 12,
      originationFeeCents: 12_000,
      originationFeeRebateMethod: 'RULE_OF_78',
      billingModel: 'AMORTIZED',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      deposits: [{
        id: 'P1',
        effectiveDate: '2026-02-01',
        amountCents: 88_849,
        refunds: [{ id: 'R1', effectiveDate: '2026-02-10', amountCents: 10_000, mode: 'REVERSAL' }],
      }],
    };
    const cert159 = core.certifyServicingLoan(loan159);
    assert.equal(cert159.status, 'CERTIFIED', '#159 RULE_OF_78 + REVERSAL cert');
    pass();
  }

  // Issue #160 WASM regression: two same-day post-payoff refunds across multiple deposits conserve every penny
  {
    const loan160 = {
      id: 'iss160',
      name: 'iss160',
      startDate: '2026-01-01',
      snapshotDate: '2026-07-15',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      termMonths: 12,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      deposits: [
        {
          id: 'PO',
          effectiveDate: '2026-05-15',
          amountCents: 1_045_000,
          refunds: [{ id: 'R1', effectiveDate: '2026-06-20', amountCents: 88_849 }],
        },
        {
          id: 'AP',
          effectiveDate: '2026-06-01',
          amountCents: 88_849,
          refunds: [{ id: 'R2', effectiveDate: '2026-06-20', amountCents: 88_849 }],
        },
      ],
    };
    const rep160 = core.evaluateServicingLoan(loan160);
    assert.equal(rep160.summary.totalRefundedCents, 177_698, '#160 totalRefundedCents');
    const cert160 = core.certifyServicingLoan(loan160);
    assert.equal(cert160.status, 'CERTIFIED', '#160 cert');
    pass();

    // Issue #161: Q1 mid-period credit timing, Q2 perTermFees scheduledPrincipal conservation, delinquencyThresholdCents
    const q1Base = {
      id: 'ISS161-Q1',
      name: 'ISS161-Q1',
      startDate: '2026-01-01',
      snapshotDate: '2026-02-01',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      termMonths: 12,
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      interestAdjustmentCreditToPrincipal: true,
      interestAdjustments: [{ id: 'G1', effectiveDate: '2026-01-20', amountCents: -50_000 }],
    };
    assert.equal(
      core.evaluateServicingLoan({ ...q1Base, billingModel: 'DAILY_SIMPLE_INTEREST' }).summary.payoffQuoteCents,
      959_840,
      '#161 Q1 DSI',
    );
    assert.equal(
      core.evaluateServicingLoan({ ...q1Base, billingModel: 'MONTHLY_ON_BALANCE' }).summary.payoffQuoteCents,
      959_500,
      '#161 Q1 MOB WHOLE',
    );
    assert.equal(
      core.evaluateServicingLoan({
        ...q1Base,
        billingModel: 'MONTHLY_ON_BALANCE',
        partialMonths: { periodLength: 'WHOLE', extraPrincipal: 'BY_DAYS' },
      }).summary.payoffQuoteCents,
      959_816,
      '#161 Q1 MOB BY_DAYS',
    );
    pass();

    const q2Loan = {
      id: 'ISS161-Q2',
      name: 'ISS161-Q2',
      startDate: '2026-01-01',
      snapshotDate: '2026-01-01',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      termMonths: 12,
      billingModel: 'AMORTIZED',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      perTermFees: Array.from({ length: 12 }, (_, i) => ({
        period: i + 1,
        feeCents: 2_500,
        label: 'Service charge',
        financeCharge: true,
      })),
    };
    const r161Q2 = core.evaluateServicingLoan(q2Loan);
    assert.equal(
      r161Q2.bills.reduce((a, b) => a + b.scheduledPrincipalCents, 0),
      1_000_000,
      '#161 Q2 sum(scheduledPrincipalCents)',
    );
    assert.equal(core.certifyServicingLoan(q2Loan).status, 'CERTIFIED', '#161 Q2 cert');
    pass();

    const dtLoan = {
      id: 'ISS161-DT',
      name: 'ISS161-DT',
      startDate: '2026-01-01',
      snapshotDate: '2026-03-02',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      termMonths: 12,
      billingModel: 'AMORTIZED',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      delinquencyThresholdCents: 100,
      deposits: [{ id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_848 }],
    };
    const rDtOn = core.evaluateServicingLoan(dtLoan);
    const rDtOff = core.evaluateServicingLoan({ ...dtLoan, delinquencyThresholdCents: 0 });
    assert.equal(rDtOff.highlights.daysPastDue, 29, '#161 DT=0 dpd');
    assert.equal(rDtOn.highlights.daysPastDue, 1, '#161 DT=100 dpd');
    assert.equal(rDtOn.summary.totalPastDueCents, 88_849, '#161 DT=100 totalPastDue');
    assert.equal(rDtOn.summary.payoffQuoteCents, rDtOff.summary.payoffQuoteCents, '#161 DT never forgives cents');
    assert.equal(core.certifyServicingLoan(dtLoan).status, 'CERTIFIED', '#161 DT cert');
    expectThrows('delinquencyThresholdCents rejects -1', () =>
      core.evaluateServicingLoan({ ...dtLoan, delinquencyThresholdCents: -1 }),
    );
    expectThrows('delinquencyThresholdCents rejects NaN', () =>
      core.evaluateServicingLoan({ ...dtLoan, delinquencyThresholdCents: Number.NaN }),
    );
    expectThrows('delinquencyThresholdCents rejects MAX+1', () =>
      core.evaluateServicingLoan({ ...dtLoan, delinquencyThresholdCents: MAX_MONETARY_CENTS + 1 }),
    );
    pass();
  }

  // Issues #163, #164, #166, #167 (v0.15.0) WASM smoke regressions
  {
    const BILL = 88_849;
    // #163: duplicate Feb payment + refund on AMORTIZED & DAILY_SIMPLE_INTEREST
    for (const billingModel of ['AMORTIZED', 'DAILY_SIMPLE_INTEREST']) {
      const inp163 = {
        id: `ISS163-${billingModel}`,
        name: 'ISS163',
        startDate: '2026-01-01',
        snapshotDate: '2026-02-25',
        principalCents: 1_000_000,
        annualRateBps: 1200,
        annualRatePct: 12.0,
        termMonths: 12,
        contractPaymentCents: BILL,
        billingModel,
        convention: 'THIRTY_360',
        roundingMode: 'ROUND_HALF_UP',
        allocationStrategy: 'FIFO',
        deposits: [
          { id: 'first', effectiveDate: '2026-02-01', amountCents: BILL },
          {
            id: 'second',
            effectiveDate: '2026-02-03',
            amountCents: BILL,
            refunds: [{ id: 'back', effectiveDate: '2026-02-10', amountCents: BILL }],
          },
        ],
      };
      const rep163 = core.evaluateServicingLoan(inp163);
      assert.equal(rep163.summary.totalPastDueCents, 0, `#163 ${billingModel} totalPastDueCents`);
      assert.equal(rep163.highlights.daysPastDue, 0, `#163 ${billingModel} daysPastDue`);
      if (billingModel === 'AMORTIZED') {
        assert.equal(rep163.summary.payoffQuoteCents, 928_520, '#163 AMORTIZED payoff');
      }
      assert.equal(core.certifyServicingLoan(inp163).status, 'CERTIFIED', `#163 ${billingModel} cert`);
    }
    pass();

    // #164: 3-month IO loan with $500 paid ahead + $100 refunded across all 3 models
    const base164 = (billingModel) => ({
      id: `ISS164-${billingModel}`,
      name: 'ISS164',
      startDate: '2026-01-01',
      snapshotDate: '2026-02-20',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      annualRatePct: 12.0,
      termMonths: 12,
      interestOnlyPeriods: 3,
      billingModel,
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      deposits: [
        {
          id: 'p',
          effectiveDate: '2026-02-01',
          amountCents: 50_000,
          refunds: [{ id: 'p back', effectiveDate: '2026-02-05', amountCents: 10_000 }],
        },
      ],
    });
    const am164 = base164('AMORTIZED');
    const r164Am = core.evaluateServicingLoan(am164);
    assert.deepEqual(
      [r164Am.bills[1].totalDueCents, r164Am.bills[2].totalDueCents],
      [9_987, 10_000],
      '#164 AMORTIZED IO bills',
    );
    assert.equal(core.certifyServicingLoan(am164).status, 'CERTIFIED', '#164 AMORTIZED cert');
    for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
      const inp164 = base164(billingModel);
      const rep164 = core.evaluateServicingLoan(inp164);
      assert.deepEqual(
        rep164.bills.slice(0, 3).map((b) => [b.totalDueCents, b.totalPaidCents]),
        [[10_000, 10_000], [9_687, 9_687], [9_700, 9_700]],
        `#164 ${billingModel} IO bills`,
      );
      for (const b of rep164.bills) {
        assert.ok(b.totalPaidCents <= b.totalDueCents, `#164 ${billingModel} bill #${b.billNo} overpaid`);
      }
      assert.equal(core.certifyServicingLoan(inp164).status, 'CERTIFIED', `#164 ${billingModel} cert`);
    }
    pass();

    // #166: THIRTY_360_US May 15 -> Jun 10 with $1 paid on May 31
    const inp166 = {
      id: 'ISS166',
      name: 'ISS166',
      startDate: '2026-05-15',
      snapshotDate: '2026-06-10',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      annualRatePct: 12.0,
      termMonths: 12,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      convention: 'THIRTY_360_US',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      deposits: [{ id: 'p1', effectiveDate: '2026-05-31', amountCents: 100 }],
    };
    const r166 = core.evaluateServicingLoan(inp166);
    assert.ok(
      Math.abs(r166.summary.payoffQuoteCents - 1_008_233) <= 1,
      `#166 payoff=${r166.summary.payoffQuoteCents}`,
    );
    assert.deepEqual(
      r166.accrualLines.map((l) => l.days),
      [16, 9],
      '#166 accrualLines days',
    );
    assert.equal(core.certifyServicingLoan(inp166).status, 'CERTIFIED', '#166 cert');
    pass();

    // #167: AMORTIZED with $150 positive interestAdjustments + Feb/Mar/Apr payments
    const inp167 = {
      id: 'ISS167',
      name: 'ISS167',
      startDate: '2026-01-01',
      snapshotDate: '2026-04-15',
      principalCents: 1_000_000,
      annualRateBps: 1200,
      annualRatePct: 12.0,
      termMonths: 12,
      billingModel: 'AMORTIZED',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      interestAdjustments: [
        { id: 'correction', effectiveDate: '2026-03-20', amountCents: 15_000, reason: 'correction' },
      ],
      deposits: [2, 3, 4].map((m) => ({
        id: `p${m}`,
        effectiveDate: `2026-0${m}-01`,
        amountCents: BILL,
      })),
    };
    const r167 = core.evaluateServicingLoan(inp167);
    assert.equal(r167.summary.totalPastDueCents, 0, '#167 totalPastDueCents');
    assert.equal(r167.summary.lateFeeCreditCents, 0, '#167 lateFeeCreditCents');
    assert.equal(
      r167.warnings.some((w) => w.code === 'LATE_FEE_COUNTED_ON_BILL'),
      false,
      '#167 no LATE_FEE_COUNTED_ON_BILL warning',
    );
    assert.equal(core.certifyServicingLoan(inp167).status, 'CERTIFIED', '#167 cert');
    pass();
  }

  // Issues #168, #169, #178: new opening-state fields & regularPaymentsCountFrom fail-closed guards
  {
    const base178 = {
      id: 'L178-BND',
      name: 'L178-BND',
      startDate: '2026-01-01',
      snapshotDate: '2026-04-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      contractPaymentCents: 88_849,
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      deposits: [],
    };
    for (const badModel of ['DAILY_SIMPLE_INTEREST', 'AMORTIZED']) {
      assert.throws(
        () => core.evaluateServicingLoan({ ...base178, billingModel: badModel, regularPaymentsCountFrom: 'DUE_DATE' }),
        /DUE_DATE|MONTHLY_ON_BALANCE/i,
        `evaluateServicingLoan ${badModel} must reject DUE_DATE`,
      );
      assert.throws(
        () =>
          core.verifyLoan(
            {
              loan: {
                id: 'V178-BND',
                loanAmount: 10000,
                annualRatePct: 12,
                term: 12,
                startDate: '2026-01-01',
                billingModel: badModel,
                regularPaymentsCountFrom: 'DUE_DATE',
                convention: 'THIRTY_360',
                roundingMode: 'ROUND_HALF_UP',
                payments: [],
              },
              reported: {},
            },
            '2026-04-01',
          ),
        /DUE_DATE|MONTHLY_ON_BALANCE/i,
        `verifyLoan ${badModel} must reject DUE_DATE`,
      );
    }
    const okMob178 = core.evaluateServicingLoan({
      ...base178,
      billingModel: 'MONTHLY_ON_BALANCE',
      regularPaymentsCountFrom: 'DUE_DATE',
      snapshotDate: '2026-04-20',
      deposits: [{ id: 'p1', effectiveDate: '2026-02-01', amountCents: 88_849 }],
    });
    assert.ok(okMob178.closingSnapshot.openBilledPrincipalCents > 0, '#178 openBilledPrincipalCents emitted');
    assert.throws(
      () =>
        core.evaluateServicingLoan({
          ...base178,
          billingModel: 'MONTHLY_ON_BALANCE',
          startDate: '2026-03-15',
          opening: {
            asOf: '2026-03-15',
            principalCents: 800_000,
            paymentsLeft: 10,
            nextDueDate: '2026-04-01',
            currentPeriodAnnualRatePct: -1,
          },
        }),
      /rate|negative/i,
      '#168 bad currentPeriodAnnualRatePct rejected',
    );
    assert.throws(
      () =>
        core.evaluateServicingLoan({
          ...base178,
          billingModel: 'DAILY_SIMPLE_INTEREST',
          startDate: '2026-03-15',
          opening: {
            asOf: '2026-03-15',
            principalCents: 800_000,
            paymentsLeft: 10,
            nextDueDate: '2026-04-01',
            currentPeriodUnpaidInterestCents: -5,
          },
        }),
      /currentPeriodUnpaidInterest|negative/i,
      '#168 negative currentPeriodUnpaidInterestCents rejected',
    );
    assert.throws(
      () =>
        core.evaluateServicingLoan({
          ...base178,
          billingModel: 'AMORTIZED',
          startDate: '2026-03-15',
          opening: {
            asOf: '2026-03-15',
            principalCents: 800_000,
            paymentsLeft: 10,
            nextDueDate: '2026-04-01',
            prepaidFuturePeriods: [
              { periodStart: '2026-05-01', dueDate: '2026-04-01', openingBalanceCents: 1000, paidInterestCents: 10 },
            ],
          },
        }),
      /prepaidFuturePeriods|periodStart/i,
      '#168 invalid prepaidFuturePeriods rejected',
    );
    assert.throws(
      () =>
        core.evaluateServicingLoan({
          ...base178,
          billingModel: 'AMORTIZED',
          startDate: '2026-03-15',
          opening: {
            asOf: '2026-03-15',
            principalCents: 800_000,
            paymentsLeft: 10,
            nextDueDate: '2026-04-01',
            pendingChanges: Array.from({ length: 501 }, (_, i) => ({
              type: 'SKIP',
              id: `s${i}`,
              effectiveDate: '2026-03-14',
              dueDate: '2026-04-01',
            })),
          },
        }),
      /pendingChanges|500/i,
      '#169 pendingChanges > 500 rejected',
    );
    pass();

    // v0.16.0 (#209, #210, #211) live WASM assertions
    const v16SingleInput = {
      id: 'V16-209',
      name: 'V16-209',
      startDate: '2026-01-01',
      firstDueDate: '2026-07-01',
      snapshotDate: '2026-01-01',
      principalCents: 100_000,
      originationFeeCents: 5_000,
      annualRatePct: 0,
      termMonths: 1,
      contractPaymentCents: 100_000,
      billingModel: 'MONTHLY_ON_BALANCE',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
    };
    const v16Single = core.evaluateServicingLoan(v16SingleInput);
    assert.equal(v16Single.tila.annualPercentageRatePct.toFixed(2), '10.53', '#209 single-payment APR');
    assert.equal(core.certifyServicingLoan(v16SingleInput).status, 'CERTIFIED', '#209 cert');
    pass();

    const v16Eom = core.evaluateServicingLoan({
      id: 'V16-210',
      name: 'V16-210',
      startDate: '2026-01-31',
      snapshotDate: '2027-01-31',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 13,
      interestOnlyPeriods: 12,
      billingModel: 'DAILY_SIMPLE_INTEREST',
      convention: 'THIRTY_360_US',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
    });
    assert.equal(v16Eom.summary.payoffQuoteCents, 1_120_000, '#210 30U/360 month-end 360-day year');
    pass();

    for (const bm of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
      assert.throws(
        () => core.evaluateServicingLoan({
          id: 'V16-211-1',
          name: 'V16-211-1',
          startDate: '2026-01-01',
          snapshotDate: '2026-04-01',
          principalCents: 1_000_000,
          annualRatePct: 12,
          termMonths: 12,
          billingModel: bm,
          waterfallScope: 'PER_BILL',
          convention: 'THIRTY_360',
          roundingMode: 'ROUND_HALF_UP',
          allocationStrategy: 'FIFO',
        }),
        /PER_BILL|waterfallScope/i,
        `#211 #1 ${bm} rejects explicit PER_BILL`,
      );
      pass();
    }

    const v16MultiEarly = core.evaluateServicingLoan({
      id: 'V16-211-2',
      name: 'V16-211-2',
      startDate: '2026-01-01',
      snapshotDate: '2026-01-02',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 26,
      contractPaymentCents: 39_671,
      paymentFrequency: 'WEEKLY',
      earlyPaymentWindowDays: 14,
      billingModel: 'MONTHLY_ON_BALANCE',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      deposits: [{ id: 'P1', effectiveDate: '2026-01-02', amountCents: 79_342 }],
    });
    assert.equal(v16MultiEarly.summary.totalPaidInterestCents, 4_529, '#211 #2 multi-bill early window');
    pass();

    const v16WpsBase = {
      id: 'V16-211-3',
      name: 'V16-211-3',
      startDate: '2026-01-01',
      snapshotDate: '2026-04-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      contractPaymentCents: 88_849,
      billingModel: 'MONTHLY_ON_BALANCE',
      convention: 'ACTUAL_365',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
    };
    const v16WpsA = core.evaluateServicingLoan({
      ...v16WpsBase,
      deposits: [
        { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
        { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88_849 },
      ],
    });
    const v16WpsB = core.evaluateServicingLoan({
      ...v16WpsBase,
      deposits: [
        { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
        { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88_849 },
        { id: 'E1', effectiveDate: '2026-03-10', amountCents: 100, extraPrincipalRule: 'BY_DAYS' },
      ],
    });
    const v16Saved = v16WpsA.summary.payoffQuoteCents - v16WpsB.summary.payoffQuoteCents;
    assert.ok(v16Saved >= 100 && v16Saved <= 103, `#211 #3 whole-period day share saved=${v16Saved}`);
    pass();

    const v16Planned = core.evaluateServicingLoan({
      id: 'V16-211-4',
      name: 'V16-211-4',
      startDate: '2026-01-10',
      firstDueDate: '2026-02-10',
      snapshotDate: '2026-01-10',
      principalCents: 554_000,
      originationFeeCents: 54_000,
      annualRatePct: 0,
      termMonths: 24,
      contractPaymentCents: 23_000,
      billingModel: 'MONTHLY_ON_BALANCE',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      paymentOverrides: [{ period: 1, paymentCents: 25_000, plannedAtOrigination: true }],
    });
    assert.equal(v16Planned.tila.annualPercentageRatePct.toFixed(2), '10.08', '#211 #4 plannedAtOrigination paymentOverride');
    pass();

    // #213: Twice-a-month Appendix J (c)(1) APR independent of month-end length + $250 fee
    for (const [startDate, firstDueDate] of [
      ['2027-02-02', '2027-02-16'],
      ['2028-02-02', '2028-02-16'],
      ['2027-04-02', '2027-04-16'],
      ['2027-03-05', '2027-03-16'],
    ]) {
      const semi213 = {
        id: 'V16-213',
        name: 'V16-213',
        startDate,
        firstDueDate,
        snapshotDate: startDate,
        principalCents: 500_000,
        annualRateBps: 3000,
        termMonths: 12,
        paymentFrequency: 'SEMI_MONTHLY',
        dueDays: [1, 16],
        billingModel: 'DAILY_SIMPLE_INTEREST',
        convention: 'THIRTY_360',
        roundingMode: 'ROUND_HALF_UP',
        allocationStrategy: 'FIFO',
        deposits: [],
      };
      const rep213 = core.evaluateServicingLoan(semi213);
      assert.equal(rep213.tila.annualPercentageRatePct.toFixed(2), '30.00', `#213 ${startDate} APR`);
      assert.equal(core.certifyServicingLoan(semi213).status, 'CERTIFIED', `#213 ${startDate} cert`);
      pass();
    }
    const semi213Fee = {
      id: 'V16-213-FEE',
      name: 'V16-213-FEE',
      startDate: '2027-03-05',
      firstDueDate: '2027-03-16',
      snapshotDate: '2027-03-05',
      principalCents: 500_000,
      originationFeeCents: 25_000,
      annualRateBps: 3000,
      termMonths: 12,
      paymentFrequency: 'SEMI_MONTHLY',
      dueDays: [1, 16],
      billingModel: 'DAILY_SIMPLE_INTEREST',
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      allocationStrategy: 'FIFO',
      deposits: [],
    };
    assert.equal(core.evaluateServicingLoan(semi213Fee).tila.annualPercentageRatePct.toFixed(2), '50.73', '#213 fee APR');
    assert.equal(core.certifyServicingLoan(semi213Fee).status, 'CERTIFIED', '#213 fee cert');
    pass();

    // #215: ACTUAL_ACTUAL_ICMA due date moved to Feb 28 counts from the previous due day ($175.00, not $167.74)
    const icma215 = {
      id: 'ICMA-215', name: 'ICMA-215', startDate: '2026-12-07', firstDueDate: '2027-01-07', snapshotDate: '2027-06-28',
      principalCents: 1_000_000, annualRatePct: 12, termMonths: 24, interestOnlyPeriods: 23,
      billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_ACTUAL_ICMA', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', deposits: [],
      changes: [{ type: 'DUE_DATE', id: 'c', effectiveDate: '2027-01-07', dueDate: '2027-02-07', newDueDate: '2027-02-28' }],
    };
    assert.equal(core.evaluateServicingLoan(icma215).bills.find((b) => b.dueDate === '2027-02-28').scheduledInterestCents, 17_500, '#215 Feb 28 ICMA');
    assert.equal(core.certifyServicingLoan(icma215).status, 'CERTIFIED', '#215 cert');
    pass();

    // #216: MONTHLY_ON_BALANCE incomplete mid-month payoff uses contract day count (ACTUAL_360 $33.33 vs ACTUAL_365 $32.88)
    const mob216 = (convention) => ({
      id: `MOB-216-${convention}`, name: 'MOB-216', startDate: '2026-01-10', firstDueDate: '2026-02-10', snapshotDate: '2026-01-20',
      principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel: 'MONTHLY_ON_BALANCE', convention,
      roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', deposits: [],
    });
    assert.equal(core.evaluateServicingLoan(mob216('ACTUAL_360')).summary.accruedInterestToSnapshotCents, 3_333, '#216 ACTUAL_360 Jan 20');
    assert.equal(core.evaluateServicingLoan(mob216('ACTUAL_365')).summary.accruedInterestToSnapshotCents, 3_288, '#216 ACTUAL_365 Jan 20');
    expectThrows('#216 negative currentPeriodPreSplitWholeShareInterestCents rejected', () =>
      core.evaluateServicingLoan({
        ...mob216('ACTUAL_365'),
        startDate: '2026-02-20',
        snapshotDate: '2026-03-01',
        opening: {
          asOf: '2026-02-20', principalCents: 1_000_000, nextDueDate: '2026-03-01', paymentsLeft: 12,
          currentPeriodSplitDate: '2026-02-20', currentPeriodPreSplitInterestCents: 1_000,
          currentPeriodPreSplitWholeShareInterestCents: -1,
        },
      }),
    );
    pass();
  }
}
