// Complete standalone TypeScript declarations for `@samemathco/twinpencils-core` (WASM bridge).
// Zero external dependencies.
//
// Numeric bounds & JS precision:
// - Monetary cent inputs on general calculators are capped at MAX_MONETARY_CENTS = 100_000_000_000_000 ($1T);
//   strict v1 contracts retain narrower contract bounds.
// - All scalar numeric parameters reject NaN, ±Infinity, fractional floats, and u32 wrap/truncation.
// - Scaled micro-cent fields (`perDiemMicroCents`, `exactInterestMicroCents`) and extreme high-APR multi-decade
//   totals can exceed `Number.MAX_SAFE_INTEGER` (2^53 - 1) for multi-billion-dollar principals; use raw `./wasm`
//   JSON string exports with `BigInt` parsing when exact representation above 2^53 - 1 is required.

import type { InitInput, SyncInitInput } from './wasm/twinpencils_wasm.js';

export declare const FEE_LEDGER_VERSION: 'fee-ledger.v1';
export declare const FIXED_MONTHLY_VERSION: 'fixed-monthly.v1';
export declare const TRANSACTION_LOG_VERSION: 'transaction-log.v1';
export declare const VALIDATION_RESULT_VERSION: 'validation-result.v1';
export declare const PROOF_CERTIFICATE_VERSION: 'proof-certificate.v1';

// --- Core Enums ---

/**
 * - `ROUND_HALF_UP`: To the nearest cent. Exactly half a cent goes away from zero.
 * - `ROUND_HALF_EVEN`: To the nearest cent. Exactly half a cent goes to the even neighbor. Also called banker's rounding.
 * - `ROUND_HALF_DOWN`: To the nearest cent. Exactly half a cent goes toward zero.
 * - `ROUND_DOWN`: Cuts the fraction off.
 * - `ROUND_UP`: Every fraction becomes a whole cent, away from zero.
 * - `ROUND_CEIL`: Up, or down, on the number line. The same as `ROUND_UP` and `ROUND_DOWN` above zero. Below zero they go the other way.
 * - `ROUND_FLOOR`: Up, or down, on the number line. The same as `ROUND_UP` and `ROUND_DOWN` above zero. Below zero they go the other way.
 * - `ROUND_HALF_CEIL`: To the nearest cent, half a cent up, or down, on the number line. They differ from `ROUND_HALF_UP` and `ROUND_HALF_DOWN` only below zero.
 * - `ROUND_HALF_FLOOR`: To the nearest cent, half a cent up, or down, on the number line. They differ from `ROUND_HALF_UP` and `ROUND_HALF_DOWN` only below zero.
 * - `ROUND_HALF_ODD`: To the nearest cent. Exactly half a cent goes to the odd neighbor.
 * - `ROUND_TO_EVEN`: Every fraction, not only a half, goes to the even, or odd, neighbor. This is not banker's rounding.
 * - `ROUND_TO_ODD`: Every fraction, not only a half, goes to the even, or odd, neighbor. This is not banker's rounding.
 * Guide: 05-day-counts-and-rounding
 */
export type RoundingMode =
  | 'ROUND_UP'
  | 'ROUND_DOWN'
  | 'ROUND_CEIL'
  | 'ROUND_FLOOR'
  | 'ROUND_HALF_UP'
  | 'ROUND_HALF_DOWN'
  | 'ROUND_HALF_EVEN'
  | 'ROUND_HALF_ODD'
  | 'ROUND_HALF_CEIL'
  | 'ROUND_HALF_FLOOR'
  | 'ROUND_TO_EVEN'
  | 'ROUND_TO_ODD';

/**
 * - `SWALLOWED`: Each fraction is dropped.
 * - `FLUSH_AT_THRESHOLD`: Fractions are collected. When they make a cent, it is charged.
 * - `FLUSH_AT_MATURITY`: Fractions are collected and charged with the last payment.
 * - `COMPOUND_IN_BALANCE`: The fraction stays in the balance and earns interest.
 * Guide: 17-rounding-and-timing
 */
export type ResiduePolicy =
  | 'SWALLOWED'
  | 'FLUSH_AT_THRESHOLD'
  | 'FLUSH_AT_MATURITY'
  | 'COMPOUND_IN_BALANCE';

/**
 * - `ACTUAL_365`: Real days, always divided by 365.
 * - `ACTUAL_360`: Real days, divided by 360. Costs about 1.4% more interest than a 365-day year.
 * - `ACTUAL_ACTUAL`: Real days, divided by the real length of the year: 366 for the days in a leap year.
 * - `ACTUAL_ACTUAL_ICMA`: Every full billing period is the same part of the year (1/12 for monthly bills). Inside a period the real days are counted.
 * - `THIRTY_360`: Every month has 30 days, the year 360. Published name: 30E/360.
 * - `THIRTY_360_US`: Months of 30 days and a year of 360, with the US rule for the end of a month. Published name: 30/360 (SIA). It is not the "Bond Basis" of ISDA, which has no rule for February.
 * - `THIRTY_ACTUAL`: 30-day months, divided by the real length of the year.
 * Guide: 05-day-counts-and-rounding
 */
export type DayCountConvention =
  | 'ACTUAL_ACTUAL'
  | 'ACTUAL_ACTUAL_ICMA'
  | 'ACTUAL_360'
  | 'ACTUAL_365'
  | 'THIRTY_360'
  | 'THIRTY_360_US'
  | 'THIRTY_ACTUAL';

/**
 * - `SAME_DAY_ZEROTH_HOUR`: Counts from the beginning of the day it came in.
 * - `SAME_DAY_END_OF_DAY`: Counts after the end of that day. The day still bears interest on the old balance.
 * - `INTRADAY_PRO_RATA`: Splits the day at the second of the payment.
 * - `NEXT_CALENDAR_DAY`: Counts from the next day, also on weekends.
 * - `NEXT_BUSINESS_DAY`: Counts from the next day on which banks work.
 * - `CUTOFF_TIME_ROLLOVER`: Before the cutoff on a business day: the same day. Otherwise the next business day.
 * Guide: 17-rounding-and-timing
 */
export type EffectiveDateRule =
  | 'SAME_DAY_ZEROTH_HOUR'
  | 'SAME_DAY_END_OF_DAY'
  | 'INTRADAY_PRO_RATA'
  | 'NEXT_CALENDAR_DAY'
  | 'NEXT_BUSINESS_DAY'
  | 'CUTOFF_TIME_ROLLOVER';

/**
 * - `DAY0_INCLUSIVE_HALF_OPEN`: The first day bears interest, the last does not.
 * - `DAY1_EXCLUSIVE_HALF_OPEN`: The first day does not, the last does. The number of days is the same.
 * - `BOTH_ENDPOINTS_INCLUSIVE`: Both do. One day more.
 * - `BOTH_ENDPOINTS_EXCLUSIVE`: Neither does. One day less.
 * Guide: 17-rounding-and-timing
 */
export type AccrualStartConvention =
  | 'DAY0_INCLUSIVE_HALF_OPEN'
  | 'DAY1_EXCLUSIVE_HALF_OPEN'
  | 'BOTH_ENDPOINTS_INCLUSIVE'
  | 'BOTH_ENDPOINTS_EXCLUSIVE';

/**
 * - `DAILY_SIMPLE_INTEREST`: Counts interest day by day on the principal that is really left. A payment changes the count on the day it arrives.
 * - `MONTHLY_ON_BALANCE`: Counts one month of interest for each bill, on the balance at the start of that month. Days inside the month don't matter, unless `partialMonths` or `earlyPaymentWindowDays` says so.
 * - `AMORTIZED`: Fixes the interest of every bill from the schedule. Early, late and extra money does not change it. Only a payoff does.
 * Guide: 04-billing-models
 */
export type BillingModel = 'AMORTIZED' | 'DAILY_SIMPLE_INTEREST' | 'MONTHLY_ON_BALANCE';
/**
 * - `RECEIVED`: The balance goes down when the money arrives. A payment that is a month late or more costs one month of interest on its principal part for each due date it passes.
 * - `DUE_DATE`: The balance goes down on the due date, paid or not. A late payment costs no extra interest until the loan's last due date has passed.
 * Guide: 04-billing-models
 */
export type RegularPaymentCountRule = 'RECEIVED' | 'DUE_DATE';
/**
 * - `FIFO`: The oldest bill first. Inside it fees, then interest, then principal.
 * - `LIFO`: The newest bill first. An old bill stays open, so the days past due keep growing.
 * - `CUSTOM_ORDER`: The oldest bill first, with the parts in the order of `customWaterfall`. A part that is missing in the list gets nothing.
 * - `EQUAL_DISTRIBUTION`: Shares the money evenly between the bills that are due. Works with `AMORTIZED` only: the other two treat it like `FIFO`.
 * Guide: 07-payments
 */
export type AllocationStrategy = 'FIFO' | 'LIFO' | 'CUSTOM_ORDER' | 'EQUAL_DISTRIBUTION';
/**
 * - `MONTHLY`: 12 bills a year, on the same day of the month.
 * - `SEMI_MONTHLY`: 24 bills a year, on two days of the month. `dueDays` names them (page 3).
 * - `BI_WEEKLY`: A bill every 14 days, 26 a year.
 * - `WEEKLY`: A bill every 7 days, 52 a year.
 * Guide: 06-rates-payments-terms
 */
export type PaymentFrequency = 'MONTHLY' | 'SEMI_MONTHLY' | 'BI_WEEKLY' | 'WEEKLY';
/**
 * - `PER_PAYMENT`: Each stretch between two payments is rounded by itself.
 * - `WITHIN_BILLING_PERIOD`: Adds up the exact interest since the last due date, and books the difference to what is already booked. It starts again on each due date.
 * - `KEEP_FRACTION`: Keeps the fraction of a cent as long as some interest is unpaid. A payment that covers all interest owed drops the fraction. On a loan that is paid on time it gives the same numbers as `PER_PAYMENT`.
 * Guide: 05-day-counts-and-rounding
 */
export type DsiInterestRoundingRule = 'PER_PAYMENT' | 'WITHIN_BILLING_PERIOD' | 'KEEP_FRACTION';
/** Waterfall scope for `AMORTIZED` loans (`'PER_BILL'` default for `AMORTIZED`). `DAILY_SIMPLE_INTEREST` and `MONTHLY_ON_BALANCE` always collect accrued/overdue interest before principal (`'ALL_DUE_BILLS'`); passing `'PER_BILL'` on those models fails closed. */
export type WaterfallScope = 'PER_BILL' | 'ALL_DUE_BILLS';
/**
 * - `ON_RECEIPT`: Books a payment on the day it arrives.
 * - `ON_DUE_DATE`: Holds an early payment and books it on the due date of the next open bill. Only a payment up to the amount of that bill and without `applyTo` is held. One cent more, and the whole payment is booked on the day it arrives.
 * Guide: 07-payments
 */
export type EarlyInstallmentRule = 'ON_RECEIPT' | 'ON_DUE_DATE';
/**
 * - `NEXT_BILLS`: Pays the next bills ahead, in order.
 * - `PRINCIPAL`: Lowers the principal. No bill is paid with it.
 * Guide: 07-payments
 */
export type DepositExcessPolicy = 'NEXT_BILLS' | 'PRINCIPAL';
/**
 * - `LATE`: A late fee.
 * - `RETURNED_PAYMENT`: A fee for a payment that bounced.
 * - `OTHER`: Any other fee.
 * Guide: 10-fees
 */
export type DatedFeeKind = 'LATE' | 'RETURNED_PAYMENT' | 'OTHER';
/**
 * - `WHOLE`: A month is a month. Extra principal lowers the interest of the whole month it arrives in. A first period of 45 days is charged as one month.
 * - `BY_DAYS`: The month is split by days. Extra principal counts from its day. A first period of 45 days is charged for 45 days.
 * Guide: 04-billing-models
 */
export type PartialMonthMode = 'WHOLE' | 'BY_DAYS';
/**
 * - `WHOLE`: A month is a month, both for a period of odd length and for extra principal.
 * - `BY_DAYS`: A period of odd length and extra principal both count by days.
 * Guide: 04-billing-models
 */
export type PartialMonthRule =
  | 'WHOLE'
  | 'BY_DAYS'
  | {
      /**
       * The rule for periods of odd length: the first one, or one that a due-date change made longer or shorter.
       * Use it when: The two cases follow different rules.
       * Left out: `'WHOLE'`
       * Guide: 04-billing-models
       */
      periodLength?: PartialMonthMode;
      /**
       * The rule for a balance that changes inside a month. `deposits[].extraPrincipalRule` sets it for one payment (page 7).
       * Use it when: The two cases follow different rules.
       * Left out: `'WHOLE'`
       * Guide: 04-billing-models
       */
      extraPrincipal?: PartialMonthMode;
    };
/**
 * - `NEXT_PAYMENTS`: The interest waits. The next payments pay it before any principal. Their amount stays the same.
 * - `NEXT_BILL`: The next bill asks for it on top of the regular payment.
 * - `AT_END`: It waits for the last bill. The payments until then are split as if there had been no skip.
 * - `WAIVED`: It is not charged at all.
 * Guide: 09-changes
 */
export type SkipInterestRule = 'NEXT_PAYMENTS' | 'NEXT_BILL' | 'AT_END' | 'WAIVED';
/**
 * - `RECALCULATE`: A new level payment that ends the loan on the same date.
 * - `KEEP`: The payment stays. The loan ends with a smaller or larger last bill.
 * - `REDUCE_BY_INTEREST_SAVED`: Each bill goes down by exactly the interest that the lower rate saves on it. The principal schedule stays.
 * Guide: 09-changes
 */
export type RateChangePaymentRule = 'KEEP' | 'RECALCULATE' | 'REDUCE_BY_INTEREST_SAVED';
/**
 * - `KEEP`: The amount stays. The added bills only ask for what is still open then, which is $0 on a loan that is on schedule.
 * - `RECALCULATE`: A new, lower level payment over all payments that are left.
 * Guide: 09-changes
 */
export type TermChangePaymentRule = 'KEEP' | 'RECALCULATE';
/**
 * - `FEDERAL_RESERVE`: The days the Federal Reserve is closed. A holiday on a Saturday does not close the Friday before.
 * - `FEDERAL_OFFICE_OPM`: The days federal offices are closed. A holiday on a Saturday closes the Friday before.
 * Guide: 10-fees
 */
export type HolidayCalendar = 'FEDERAL_RESERVE' | 'FEDERAL_OFFICE_OPM';
/** - `ALL`: Everything that is unpaid on that day. Guide: 09-changes */
export type AddToPrincipalAmount = 'ALL' | number;
/** - `LAST_BILL`: It is paid after the principal that bears interest, by the last bills. Guide: 09-changes */
export type SetAsideDueOn = 'LAST_BILL';
/**
 * - `KEEP`: It stays owed, without interest on it, and the new payments pay it first.
 * - `ADD_TO_PRINCIPAL`: It becomes principal and bears interest.
 * - `FORGIVE`: It is dropped and counted in `summary.totalForgivenCents`.
 * Guide: 09-changes
 */
export type ModifyUnpaidInterestRule = 'KEEP' | 'ADD_TO_PRINCIPAL' | 'FORGIVE';
/**
 * - `KEEP`: The missed bills stay due and late. The new schedule covers only the rest.
 * - `CLEAR`: The missed bills go to $0 and their money is part of the new schedule. The loan is current.
 * Guide: 09-changes
 */
export type ModifyPastDueBillsRule = 'KEEP' | 'CLEAR';
/**
 * - `SUMMARY`: `summary`: all totals.
 * - `HIGHLIGHTS`: `highlights`: status, days past due, what kind of loan it is.
 * - `WARNINGS`: `warnings`
 * - `BILLS`: `bills`: every bill, past and future.
 * - `DEPOSIT_TRACES`: `depositTraces`: how each payment was split.
 * - `ACCRUAL_LINES`: `accrualLines`: the days, balances and rates behind the interest.
 * - `FEE_LEDGER`: `feeLedger`: each dated fee, and what was paid on it.
 * - `INTEREST_ADJUSTMENTS`: `interestAdjustments`
 * - `LATE_FEES`: `lateFees`: which late fees are right, missing or too high (page 10).
 * - `AMOUNTS_ASKED`: `amountsAsked`: were the amounts on the statements right (page 10)?
 * - `MODIFICATIONS`: `modifications`: the terms of each `MODIFY`.
 * - `CLOSING_SNAPSHOT`: `closingSnapshot`
 * - `TILA`: `tila`: APR and the disclosure.
 * - `MARKDOWN`: `markdownExplanation`: a short text for people.
 * Guide: 13-report
 */
export type ServicingReportSection =
  | 'SUMMARY'
  | 'HIGHLIGHTS'
  | 'TILA'
  | 'BILLS'
  | 'DEPOSIT_TRACES'
  | 'FEE_LEDGER'
  | 'INTEREST_ADJUSTMENTS'
  | 'ACCRUAL_LINES'
  | 'CLOSING_SNAPSHOT'
  | 'MARKDOWN'
  | 'LATE_FEES'
  | 'MODIFICATIONS'
  | 'WARNINGS'
  | 'AMOUNTS_ASKED';
/**
 * - `FLAT_CENTS`: The same amount each time.
 * - `PERCENT_OF_UNPAID`: A percentage of what is still open on the bill after the grace days.
 * - `PERCENT_OF_INSTALLMENT`: A percentage of the whole bill, even if only $1 is open.
 * Guide: 10-fees
 */
export type LateFeeCalcMode = 'FLAT_CENTS' | 'PERCENT_OF_INSTALLMENT' | 'PERCENT_OF_UNPAID';

// --- fixed-monthly.v1 ---

export interface FixedMonthlyInput {
  /**
   * Fixed words: `'fixed-monthly.v1'`, `'USD'`, `'30E/360'`, `'HALF_EVEN'`. They say which rules both sides mean.
   * Left out: Refused (`REQUIRED`)
   * Guide: 16-apr-and-single-calculations
   */
  readonly version: 'fixed-monthly.v1';
  /**
   * Fixed words: `'fixed-monthly.v1'`, `'USD'`, `'30E/360'`, `'HALF_EVEN'`. They say which rules both sides mean.
   * Left out: Refused (`REQUIRED`)
   * Guide: 16-apr-and-single-calculations
   */
  readonly currency: 'USD';
  /**
   * Fixed words: `'fixed-monthly.v1'`, `'USD'`, `'30E/360'`, `'HALF_EVEN'`. They say which rules both sides mean.
   * Left out: Refused (`REQUIRED`)
   * Guide: 16-apr-and-single-calculations
   */
  readonly dayCount: '30E/360';
  /**
   * Fixed words: `'fixed-monthly.v1'`, `'USD'`, `'30E/360'`, `'HALF_EVEN'`. They say which rules both sides mean.
   * Left out: Refused (`REQUIRED`)
   * Guide: 16-apr-and-single-calculations
   */
  readonly rounding: 'HALF_EVEN';
  /**
   * The first day. It must be the first of a month.
   * Left out: Refused
   * Guide: 16-apr-and-single-calculations
   */
  startDate: string;
  /**
   * $100 to $1,000,000; 0 to 3000 (30%); 1 to 12 payments.
   * Use it when: Always. For longer loans use `calculateLoanSchedule`.
   * Left out: Refused
   * Guide: 16-apr-and-single-calculations
   */
  principalCents: number;
  /**
   * $100 to $1,000,000; 0 to 3000 (30%); 1 to 12 payments.
   * Use it when: Always. For longer loans use `calculateLoanSchedule`.
   * Left out: Refused
   * Guide: 16-apr-and-single-calculations
   */
  annualRateBps: number;
  /**
   * $100 to $1,000,000; 0 to 3000 (30%); 1 to 12 payments.
   * Use it when: Always. For longer loans use `calculateLoanSchedule`.
   * Left out: Refused
   * Guide: 16-apr-and-single-calculations
   */
  termMonths: number;
}

export interface FixedMonthlyPeriod {
  /** The number of the payment, and its due date. Guide: 16-apr-and-single-calculations */
  period: number;
  /** The number of the payment, and its due date. Guide: 16-apr-and-single-calculations */
  dueDate: string;
  /** The principal before and after it. Guide: 16-apr-and-single-calculations */
  openingCents: number;
  /** The split of the payment, and its amount. The last payment can differ by some cents. Guide: 16-apr-and-single-calculations */
  interestCents: number;
  /** The split of the payment, and its amount. The last payment can differ by some cents. Guide: 16-apr-and-single-calculations */
  principalCents: number;
  /** The split of the payment, and its amount. The last payment can differ by some cents. Guide: 16-apr-and-single-calculations */
  paymentCents: number;
  /** The principal before and after it. Guide: 16-apr-and-single-calculations */
  closingCents: number;
}

export interface FixedMonthlySchedule {
  /** `'fixed-monthly.v1'` and `'USD'`. Guide: 16-apr-and-single-calculations */
  version: 'fixed-monthly.v1';
  /** `true` with a schedule, `false` with an `error`. Test it first. Guide: 16-apr-and-single-calculations */
  ok: true;
  /** `'fixed-monthly.v1'` and `'USD'`. Guide: 16-apr-and-single-calculations */
  currency: 'USD';
  /** The payment. Guide: 16-apr-and-single-calculations */
  regularPaymentCents: number;
  /** All interest, and all payments together. Guide: 16-apr-and-single-calculations */
  totalInterestCents: number;
  /** All interest, and all payments together. Guide: 16-apr-and-single-calculations */
  totalPaymentCents: number;
  /** One line per payment: Guide: 16-apr-and-single-calculations */
  schedule: FixedMonthlyPeriod[];
}

/**
 * - `INVALID_OBJECT`: The request is no object.
 * - `REQUIRED`: A field is missing.
 * - `UNSUPPORTED_VERSION`: Another `version`.
 * - `UNKNOWN_FIELD`: A field that does not exist here.
 * - `UNSUPPORTED_VALUE`: Another currency, day count or rounding.
 * - `INVALID_DATE`: No date, or not the first of a month.
 * - `INVALID_INTEGER`: An amount that is no whole number.
 * - `OUT_OF_RANGE`: Outside the limits above.
 * Guide: 16-apr-and-single-calculations
 */
export type FixedMonthlyErrorCode =
  | 'INVALID_OBJECT'
  | 'REQUIRED'
  | 'UNSUPPORTED_VERSION'
  | 'UNKNOWN_FIELD'
  | 'UNSUPPORTED_VALUE'
  | 'INVALID_DATE'
  | 'INVALID_INTEGER'
  | 'OUT_OF_RANGE';

export interface FixedMonthlyError {
  /** `'fixed-monthly.v1'` and `'USD'`. Guide: 16-apr-and-single-calculations */
  version: 'fixed-monthly.v1';
  /** `true` with a schedule, `false` with an `error`. Test it first. Guide: 16-apr-and-single-calculations */
  ok: false;
  /** Only with `ok: false`: `code` says what is wrong, `field` where (`'$'` is the request as a whole). Guide: 16-apr-and-single-calculations */
  error: { code: FixedMonthlyErrorCode; field: keyof FixedMonthlyInput | '$' };
}

// --- transaction-log.v1 & validation-result.v1 ---

/**
 * - `INVALID_INPUT`: The log is not well formed.
 * - `AMBIGUOUS`: The order of the events is not clear.
 * - `RULE_VIOLATION`: The product does not allow this event.
 * - `UNSUPPORTED`: This function cannot do it, for example a part payment.
 * - `INDETERMINATE`: Something is missing, for example a payment that was due.
 * Guide: 16-apr-and-single-calculations
 */
export type TransactionLogFailureStatus =
  | 'INVALID_INPUT'
  | 'AMBIGUOUS'
  | 'RULE_VIOLATION'
  | 'UNSUPPORTED'
  | 'INDETERMINATE';

export interface TransactionLogRow extends FixedMonthlyPeriod {
  /** Which payment paid it (`null`: not yet paid), and the rate. Guide: 16-apr-and-single-calculations */
  paymentId: string | null;
  /** Which payment paid it (`null`: not yet paid), and the rate. Guide: 16-apr-and-single-calculations */
  annualRateBps: number;
}

export interface TransactionLogChange {
  /** Which event, when, after which payment, from which rate, to 0. Guide: 16-apr-and-single-calculations */
  eventId: string;
  /** Which event, when, after which payment, from which rate, to 0. Guide: 16-apr-and-single-calculations */
  effectiveDate: string;
  /** Which event, when, after which payment, from which rate, to 0. Guide: 16-apr-and-single-calculations */
  afterPeriod: number;
  /** Which event, when, after which payment, from which rate, to 0. Guide: 16-apr-and-single-calculations */
  fromBps: number;
  /** Which event, when, after which payment, from which rate, to 0. Guide: 16-apr-and-single-calculations */
  toBps: 0;
  /** What was left then, and the new payment. Guide: 16-apr-and-single-calculations */
  remainingPrincipalCents: number;
  /** What was left then, and the new payment. Guide: 16-apr-and-single-calculations */
  remainingMonths: number;
  /** What was left then, and the new payment. Guide: 16-apr-and-single-calculations */
  regularPaymentCents: number;
}

export type TransactionLogResult =
  | {
      /** `'validation-result.v1'`. Guide: 16-apr-and-single-calculations */
      readonly version: 'validation-result.v1';
      /** `'CALCULATED'`, or the kind of failure (`TransactionLogFailureStatus`). Guide: 16-apr-and-single-calculations */
      readonly status: TransactionLogFailureStatus;
      /** Only when it was not calculated: the reason, and the number of the event (0 when it is not about an event). Guide: 16-apr-and-single-calculations */
      readonly code: string;
      /** Only when it was not calculated: the reason, and the number of the event (0 when it is not about an event). Guide: 16-apr-and-single-calculations */
      readonly at: number;
    }
  | {
      /** `'validation-result.v1'`. Guide: 16-apr-and-single-calculations */
      readonly version: 'validation-result.v1';
      /** `'CALCULATED'`, or the kind of failure (`TransactionLogFailureStatus`). Guide: 16-apr-and-single-calculations */
      readonly status: 'CALCULATED';
      /** The product, the day, and `'USD'`. Guide: 16-apr-and-single-calculations */
      readonly productId: string;
      /** The product, the day, and `'USD'`. Guide: 16-apr-and-single-calculations */
      readonly asOf: string;
      /** The product, the day, and `'USD'`. Guide: 16-apr-and-single-calculations */
      readonly currency: 'USD';
      /** The payment at the start, and the last due date. Guide: 16-apr-and-single-calculations */
      readonly originalPaymentCents: number;
      /** The payment at the start, and the last due date. Guide: 16-apr-and-single-calculations */
      readonly maturityDate: string;
      /** The principal on the day. Guide: 16-apr-and-single-calculations */
      readonly asOfBalanceCents: number;
      /** All interest and all payments over the whole term. Guide: 16-apr-and-single-calculations */
      readonly totalInterestCents: number;
      /** All interest and all payments over the whole term. Guide: 16-apr-and-single-calculations */
      readonly totalPaymentCents: number;
      /** The change of the rate, or `null`: Guide: 16-apr-and-single-calculations */
      readonly change: TransactionLogChange | null;
      /** The lines of `calculateFixedMonthly`, and in each: Guide: 16-apr-and-single-calculations */
      readonly schedule: TransactionLogRow[];
    };

// --- Portfolio Verify ---

export interface LoanPayment {
  /** Name, first day, amount in dollars, number of monthly payments (at most 360). Guide: 14-verify */
  id: string;
  /** The payments: `id`, day, dollars. Guide: 14-verify */
  date: string;
  /** The payments: `id`, day, dollars. Guide: 14-verify */
  amount: number;
  /** When true, applies the payment directly to principal across all 3 billing models (#63). */
  principalOnly?: boolean;
}

export interface Loan {
  /** Name, first day, amount in dollars, number of monthly payments (at most 360). Guide: 14-verify */
  id: string;
  /** Name, first day, amount in dollars, number of monthly payments (at most 360). Guide: 14-verify */
  loanAmount: number;
  /** Annual interest rate as a decimal fraction (e.g. `0.12` for 12%). Optional when `annualRatePct` is provided. */
  annualInterestRate?: number;
  /** Optional annual interest rate as a percentage (e.g. `12` for 12%, matching `ServicingLoanInput`). */
  annualRatePct?: number;
  /** Name, first day, amount in dollars, number of monthly payments (at most 360). Guide: 14-verify */
  term: number;
  /** Name, first day, amount in dollars, number of monthly payments (at most 360). Guide: 14-verify */
  startDate: string;
  /** The payments: `id`, day, dollars. Guide: 14-verify */
  payments: LoanPayment[];
  /**
   * How interest is counted (page 4).
   * Use it when: Give it always. The default is not the most common kind of loan.
   * Left out: `'AMORTIZED'`
   * Guide: 14-verify
   */
  billingModel?: BillingModel;
  /** `MONTHLY_ON_BALANCE` only (#178): `'RECEIVED'` (default) or `'DUE_DATE'` (scheduled principal leaves interest basis on its due date). */
  regularPaymentsCountFrom?: RegularPaymentCountRule;
  /**
   * Day count and rounding (page 5).
   * Use it when: Give them always.
   * Left out: `'ACTUAL_365'` for daily interest, `'THIRTY_360'` for the other two; `'ROUND_HALF_EVEN'`
   * Guide: 14-verify
   */
  convention?: DayCountConvention;
  /**
   * Day count and rounding (page 5).
   * Use it when: Give them always.
   * Left out: `'ACTUAL_365'` for daily interest, `'THIRTY_360'` for the other two; `'ROUND_HALF_EVEN'`
   * Guide: 14-verify
   */
  roundingMode?: RoundingMode;
  /**
   * The signed payment, in cents.
   * Use it when: The contract states it.
   * Left out: Calculated
   * Guide: 14-verify
   */
  contractPaymentCents?: number;
  /**
   * Differences up to this many cents are not listed.
   * Use it when: The other system rounds in another way and you look for larger differences.
   * Left out: 0
   * Guide: 14-verify
   */
  toleranceCents?: number;
  /**
   * The due dates (page 3).
   * Use it when: The due day is not the start day, or you use `'WITHIN_BILLING_PERIOD'`.
   * Left out: Every month on the start day
   * Guide: 14-verify
   */
  dueDay?: number;
  /** Optional first scheduled due date (`YYYY-MM-DD`, #62) for `WITHIN_BILLING_PERIOD` rounding. */
  firstDueDate?: string;
  /** Optional explicit ordered list of billing due dates (`YYYY-MM-DD`, #62). */
  dueDates?: string[];
  /** Optional per-period due-date overrides (`period` is 1-based). Emits `UNUSED_DUE_DATE_OVERRIDE` if a period matches no bill. */
  dueDateOverrides?: ServicingDueDateOverride[];
  /**
   * When interest is rounded to a cent (page 5). Daily interest only.
   * Use it when: The ledger rounds once per billing period.
   * Left out: `'PER_PAYMENT'`
   * Guide: 14-verify
   */
  interestRoundingRule?: DsiInterestRoundingRule;
  /**
   * A list of `effectiveDate` with `annualRatePct` or `annualRateBps`.
   * Use it when: The rate changed.
   * Left out: None
   * Guide: 14-verify
   */
  rateChanges?: DsiRateSegment[];
  /**
   * Dated fees (page 10).
   * Use it when: Fees were charged. Without them a posted fee cannot be explained.
   * Left out: None
   * Guide: 14-verify
   */
  fees?: ServicingDatedFee[];
  /**
   * How early a payment may come and still pay its bill, and whether it counts from its due date. Monthly method only (page 4).
   * Use it when: The agreement or the other system does not use the defaults.
   * Left out: 15, `'RECEIVED'`
   * Guide: 14-verify
   */
  earlyPaymentWindowDays?: number;
}

/**
 * - `interest`: The interest part of a payment.
 * - `fees`: The fee part.
 * - `principal`: The principal part.
 * - `balance`: The principal after the payment.
 * Guide: 14-verify
 */
export type PostingField = 'interest' | 'fees' | 'principal' | 'balance';
export type Posting = Record<PostingField, number>;

export interface SeedEvidence {
  /**
   * A note about an error you planted: which payment, which field (`'interest'` or `'fees'`), how much (`amount`), and why.
   * Use it when: Demonstrations and tests.
   * Left out: Nothing
   * Guide: 14-verify
   */
  paymentId: string;
  /**
   * A note about an error you planted: which payment, which field (`'interest'` or `'fees'`), how much (`amount`), and why.
   * Use it when: Demonstrations and tests.
   * Left out: Nothing
   * Guide: 14-verify
   */
  field: 'interest' | 'fees';
  /** The payments: `id`, day, dollars. Guide: 14-verify */
  amount: number;
  /**
   * A note about an error you planted: which payment, which field (`'interest'` or `'fees'`), how much (`amount`), and why.
   * Use it when: Demonstrations and tests.
   * Left out: Nothing
   * Guide: 14-verify
   */
  reason: string;
}

export interface LoanCase {
  /**
   * The short loan, and the split the other system posted: one `Posting` per payment id.
   * Use it when: Always in the simple case.
   * Guide: 14-verify
   */
  loan: Loan;
  /**
   * The short loan, and the split the other system posted: one `Posting` per payment id.
   * Use it when: Always in the simple case.
   * Guide: 14-verify
   */
  reported: Record<string, Posting>;
  /**
   * A note about an error you planted: which payment, which field (`'interest'` or `'fees'`), how much (`amount`), and why.
   * Use it when: Demonstrations and tests.
   * Left out: Nothing
   * Guide: 14-verify
   */
  seed?: SeedEvidence;
}

/** Callers may supply cent fields (`*Cents`), dollar fields, or both when they agree after rounding to cents; conflicting aliases fail closed (#255). */
export interface ServicingPostedPayment {
  /** Which payment the record is about: the `id` in `deposits[]`. Guide: 14-verify */
  depositId: string;
  /**
   * How the other system split the payment, in cents.
   * Left out: 0, so a difference will show
   * Guide: 14-verify
   */
  feesCents?: number;
  /**
   * How the other system split the payment, in cents.
   * Left out: 0, so a difference will show
   * Guide: 14-verify
   */
  interestCents?: number;
  /**
   * How the other system split the payment, in cents.
   * Left out: 0, so a difference will show
   * Guide: 14-verify
   */
  principalCents?: number;
  /**
   * The principal after the payment in the other system.
   * Use it when: You know it.
   * Left out: Taken as right, not compared
   * Guide: 14-verify
   */
  balanceCents?: number;
  /**
   * How the other system split the payment, and the principal after it, in dollars.
   * Use it when: Your export has dollars. Give one of the two, or both with the same value.
   * Left out: The fields in cents count
   * Guide: 14-verify
   */
  fees?: number;
  /**
   * How the other system split the payment, and the principal after it, in dollars.
   * Use it when: Your export has dollars. Give one of the two, or both with the same value.
   * Left out: The fields in cents count
   * Guide: 14-verify
   */
  interest?: number;
  /**
   * How the other system split the payment, and the principal after it, in dollars.
   * Use it when: Your export has dollars. Give one of the two, or both with the same value.
   * Left out: The fields in cents count
   * Guide: 14-verify
   */
  principal?: number;
  /**
   * How the other system split the payment, and the principal after it, in dollars.
   * Use it when: Your export has dollars. Give one of the two, or both with the same value.
   * Left out: The fields in cents count
   * Guide: 14-verify
   */
  balance?: number;
}

export interface ServicingVerifyCase {
  /**
   * The loan as you give it to `evaluateServicingLoan`.
   * Use it when: Always in the full case.
   * Guide: 14-verify
   */
  servicingLoan: ServicingLoanInput;
  /**
   * One record for each payment that counts on `asOf`.
   * Use it when: Always in the full case.
   * Left out: Required. A missing record is refused.
   * Guide: 14-verify
   */
  posted: ServicingPostedPayment[];
  /**
   * Differences up to this many cents are not listed.
   * Use it when: The other system rounds in another way and you look for larger differences.
   * Left out: 0
   * Guide: 14-verify
   */
  toleranceCents?: number;
  /**
   * A note about an error you planted yourself. It comes back unchanged.
   * Use it when: You build a demonstration or a test.
   * Left out: Nothing
   * Guide: 14-verify
   */
  seed?: SeedEvidence;
}

export type VerifyCaseInput = LoanCase | ServicingVerifyCase;

export interface FieldComparison {
  /** Which number, what the contract gives, what the other system has, and reported minus expected. In dollars. Guide: 14-verify */
  field: PostingField;
  /** Which number, what the contract gives, what the other system has, and reported minus expected. In dollars. Guide: 14-verify */
  expected: number;
  /** Which number, what the contract gives, what the other system has, and reported minus expected. In dollars. Guide: 14-verify */
  reported: number;
  /** Which number, what the contract gives, what the other system has, and reported minus expected. In dollars. Guide: 14-verify */
  delta: number;
}

export interface VerifiedPaymentRow {
  /** Which payment, its day, and its amount in dollars. Guide: 14-verify */
  id: string;
  /** Which payment, its day, and its amount in dollars. Guide: 14-verify */
  date: string;
  /** Which payment, its day, and its amount in dollars. Guide: 14-verify */
  amount: number;
  /** All four fields of this payment, equal or not. Guide: 14-verify */
  comparisons: FieldComparison[];
  /** Only the fields that differ by more than the tolerance. Guide: 14-verify */
  changes: FieldComparison[];
}

export interface VerifiedLoan {
  /** The version of the library. Store it with the result. Guide: 14-verify */
  coreVersion: string;
  /** The loan as it was read. Check here that your input was understood. Guide: 14-verify */
  loan: Loan;
  /** One line per payment. Guide: 14-verify */
  rows: VerifiedPaymentRow[];
  /** The first line with a difference. Start here: later differences often follow from it. Missing when all agree. Guide: 14-verify */
  firstDifference?: VerifiedPaymentRow;
  /** Your own note. Guide: 14-verify */
  seed?: SeedEvidence;
  /** The balance after the last payment, and how far apart the two are. Guide: 14-verify */
  endingBalance: FieldComparison;
  /** The balance after the last payment, and how far apart the two are. Guide: 14-verify */
  endingBalanceDelta: number;
}

export interface PortfolioLoanError {
  /** The cases that could not be read, and why. Guide: 14-verify */
  loanId: string;
  /** The cases that could not be read, and why. Guide: 14-verify */
  error: string;
}

export interface DashboardTotals {
  /** The ending balances. Guide: 14-verify */
  expected: number;
  /** The ending balances. Guide: 14-verify */
  reported: number;
  /** How many payments, and how much money. Guide: 14-verify */
  receipts: number;
  /** How many payments, and how much money. Guide: 14-verify */
  received: number;
  /** How the payments should have been split. Guide: 14-verify */
  principal: number;
  /** How the payments should have been split. Guide: 14-verify */
  interest: number;
  /** How the payments should have been split. Guide: 14-verify */
  fees: number;
  /** For each `month`, the sum of the balance differences at that time (`gap`). It shows when a problem began. Guide: 14-verify */
  history: { month: string; gap: number }[];
}

export interface PortfolioReport {
  /** The version and the day of the check. Guide: 14-verify */
  coreVersion: string;
  /** The version and the day of the check. Guide: 14-verify */
  asOf: string;
  /** How many cases came in, how many agree, how many differ. Guide: 14-verify */
  checked: number;
  /** How many cases came in, how many agree, how many differ. Guide: 14-verify */
  matched: number;
  /** The largest ending balance difference, and all of them added up without their signs. Guide: 14-verify */
  largestDifference: number;
  /** One `VerifiedLoan` for each case that could be read. Guide: 14-verify */
  results: VerifiedLoan[];
  /** The cases that could not be read, and why. Guide: 14-verify */
  errors: PortfolioLoanError[];
  /** How many cases came in, how many agree, how many differ. Guide: 14-verify */
  flagged: number;
  /** The largest ending balance difference, and all of them added up without their signs. Guide: 14-verify */
  affected: number;
  /** Sums over all loans, in dollars: Guide: 14-verify */
  totals: DashboardTotals;
}

export interface DifferenceCause {
  /** The cause and a sentence about it. Guide: 14-verify */
  code: string;
  /** The cause and a sentence about it. Guide: 14-verify */
  detail: string;
  /** How many of the later payments the same mistake explains, out of how many. Guide: 14-verify */
  laterPaymentsExplained: number;
  /** How many of the later payments the same mistake explains, out of how many. Guide: 14-verify */
  laterPayments: number;
}

export interface ExplainedDifference {
  /** Which payment, and the first field that differs: fees, then interest, then principal, then balance. Guide: 14-verify */
  paymentId: string;
  /** Which payment, and the first field that differs: fees, then interest, then principal, then balance. Guide: 14-verify */
  date: string;
  /** Which payment, and the first field that differs: fees, then interest, then principal, then balance. Guide: 14-verify */
  field: PostingField;
  /** What the contract gives for this payment from the other system's balance, what was posted, and reported minus expected. Guide: 14-verify */
  expectedCents: number;
  /** What the contract gives for this payment from the other system's balance, what was posted, and reported minus expected. Guide: 14-verify */
  reportedCents: number;
  /** What the contract gives for this payment from the other system's balance, what was posted, and reported minus expected. Guide: 14-verify */
  deltaCents: number;
  /**
   * `'EXPECTED_CONTRACT'`: the input is complete enough to judge. `'INPUT_INCOMPLETE'`: something is missing in your input, for example the fees. Complete it before you decide.
   * Guide: 14-verify
   */
  supportedSide: 'EXPECTED_CONTRACT' | 'INPUT_INCOMPLETE';
  /** The mistakes that give this posting, best one first. Empty when none fits. Guide: 14-verify */
  causes: DifferenceCause[];
}

export interface LoanDifferenceExplanation {
  /** Version, loan, day. Guide: 14-verify */
  coreVersion: string;
  /** Version, loan, day. Guide: 14-verify */
  loanId: string;
  /** Version, loan, day. Guide: 14-verify */
  asOf: string;
  /** One line for each payment that differs. Guide: 14-verify */
  differences: ExplainedDifference[];
  /** How far apart the balances are at the end. Guide: 14-verify */
  endingBalanceDeltaCents: number;
  /** The first cause of the first difference. Missing when there is none. Guide: 14-verify */
  primaryCause?: string;
}

export interface PortfolioCauseGroup {
  /** The cause of the group. `'UNEXPLAINED'` when no cause fits. Guide: 14-verify */
  code: string;
  /** How many loans, and which. Guide: 14-verify */
  loanCount: number;
  /** How many loans, and which. Guide: 14-verify */
  loanIds: string[];
  /** The ending balance differences of these loans, added up without signs. Guide: 14-verify */
  totalImpactCents: number;
}

export interface PortfolioExplanationReport {
  /** Version, day, how many cases, and how many of them differ. Guide: 14-verify */
  coreVersion: string;
  /** Version, day, how many cases, and how many of them differ. Guide: 14-verify */
  asOf: string;
  /** Version, day, how many cases, and how many of them differ. Guide: 14-verify */
  checked: number;
  /** Version, day, how many cases, and how many of them differ. Guide: 14-verify */
  loansWithDifferences: number;
  /** One `LoanDifferenceExplanation` per case that could be read. Guide: 14-verify */
  loans: LoanDifferenceExplanation[];
  /** The loans grouped by `primaryCause`, the largest group first. Work through these, not through single loans. Guide: 14-verify */
  causeGroups: PortfolioCauseGroup[];
  /** The cases that could not be read. Guide: 14-verify */
  errors: PortfolioLoanError[];
}

// --- Fee Ledger (fee-ledger.v1) ---

/**
 * - `DELINQUENCY`: Groups late fees. It changes no number.
 * - `PAYMENT_CHANNEL`: Groups fees for a way to pay. It changes no number.
 * - `RETURNED_PAYMENT`: Groups fees for returned payments. It changes no number.
 * - `ORIGINATION`: Groups fees at the start of the loan. It changes no number.
 * - `SERVICING`: Groups running fees. It changes no number.
 * - `MODIFICATION`: Groups fees for changes. It changes no number.
 * - `PAYOFF`: Groups fees at the end of the loan. It changes no number.
 * - `DEFAULT`: Groups the costs of collecting. It changes no number.
 * - `CUSTOM`: Your own group. It changes no number.
 * Guide: 18-fee-ledger
 */
export type FeeCategory =
  | 'DELINQUENCY'
  | 'PAYMENT_CHANNEL'
  | 'RETURNED_PAYMENT'
  | 'ORIGINATION'
  | 'SERVICING'
  | 'MODIFICATION'
  | 'PAYOFF'
  | 'DEFAULT'
  | 'CUSTOM';

/**
 * - `ACH_AUTOPAY`: An automatic bank payment. A fee rule can make it free in `exemptChannels`.
 * - `ACH_ONE_TIME`: A single bank payment. A fee rule can make it free in `exemptChannels`.
 * - `DEBIT_CARD`: A card payment. A fee rule can make it free in `exemptChannels`.
 * - `PHONE_AGENT`: A payment that a person takes on the phone. A fee rule can make it free in `exemptChannels`.
 * - `CHECK`: A check. A fee rule can make it free in `exemptChannels`.
 * - `WIRE`: A wire. A fee rule can make it free in `exemptChannels`.
 * - `PORTAL_FREE`: A payment on your website that is always meant to be free. List it in `exemptChannels`.
 * Guide: 18-fee-ledger
 */
export type PaymentChannel =
  | 'ACH_AUTOPAY'
  | 'ACH_ONE_TIME'
  | 'DEBIT_CARD'
  | 'PHONE_AGENT'
  | 'CHECK'
  | 'WIRE'
  | 'PORTAL_FREE';

/**
 * - `INTEREST_FEES_PRINCIPAL`: Interest, then fees, then principal.
 * - `FEES_INTEREST_PRINCIPAL`: Fees first.
 * - `INTEREST_PRINCIPAL_FEES`: Interest and the planned principal of the bill, then fees, and what is left goes to principal.
 * Guide: 18-fee-ledger
 */
export type WaterfallOrder =
  | 'INTEREST_FEES_PRINCIPAL'
  | 'FEES_INTEREST_PRINCIPAL'
  | 'INTEREST_PRINCIPAL_FEES';

/**
 * - `FLAT_CENTS`: A fixed amount.
 * - `PERCENT_OF_INSTALLMENT`: A part of the regular payment.
 * - `PERCENT_OF_PRINCIPAL`: A part of the principal on the day of the fee.
 * - `TIERED_BY_BALANCE`: An amount by the principal on the day of the fee.
 * Guide: 18-fee-ledger
 */
export type FeeCalculationMode =
  | 'FLAT_CENTS'
  | 'PERCENT_OF_INSTALLMENT'
  | 'PERCENT_OF_PRINCIPAL'
  | 'TIERED_BY_BALANCE';

export interface FeeTier {
  /**
   * The step goes up to this balance. `null` is the last step, without an end.
   * Use it when: Always, rising from step to step.
   * Guide: 18-fee-ledger
   */
  upToBalanceCents: number | null;
  /** The amount of the step. Guide: 18-fee-ledger */
  feeCents: number;
}

export interface FeeCalculationRule {
  /** How the highest amount is worked out. Guide: 18-fee-ledger */
  mode: FeeCalculationMode;
  /**
   * The amount for `FLAT_CENTS`.
   * Use it when: With that mode.
   * Left out: 0, so every fee is too high
   * Guide: 18-fee-ledger
   */
  flatCents?: number;
  /**
   * The percentage: 500 is 5%.
   * Use it when: With the two percent modes.
   * Left out: 0
   * Guide: 18-fee-ledger
   */
  rateBps?: number;
  /**
   * The amount is never below or above this.
   * Use it when: "5%, at least $15, at most $25."
   * Left out: No limit
   * Guide: 18-fee-ledger
   */
  minCents?: number;
  /**
   * The amount is never below or above this.
   * Use it when: "5%, at least $15, at most $25."
   * Left out: No limit
   * Guide: 18-fee-ledger
   */
  maxCents?: number;
  /**
   * Steps by the balance.
   * Use it when: With `TIERED_BY_BALANCE`.
   * Left out: None, so 0
   * Guide: 18-fee-ledger
   */
  tiers?: FeeTier[];
}

export interface FeeRuleDefinition {
  /** The name events use: capitals, digits and `_`, 2 to 48 characters, also `CUSTOM:NAME`. Guide: 18-fee-ledger */
  code: string;
  /** The name in messages. Guide: 18-fee-ledger */
  label: string;
  /** A group for your reports. It changes no number. Guide: 18-fee-ledger */
  category: FeeCategory;
  /**
   * `'PERMIT'`: allowed within the rule. `'PROHIBIT'`: every such fee is refused.
   * Use it when: Always. Write forbidden fees down too, the message is then clear.
   * Guide: 18-fee-ledger
   */
  policy: 'PERMIT' | 'PROHIBIT';
  /**
   * The highest amount.
   * Use it when: Always, also for a forbidden fee.
   * Guide: 18-fee-ledger
   */
  calculation: FeeCalculationRule;
  /**
   * Days after the due date in which no fee is allowed (0 to 60). It also refuses a fee when the bill was paid in full by then.
   * Use it when: Late fees.
   * Left out: No such check
   * Guide: 18-fee-ledger
   */
  graceDays?: number;
  /**
   * How often per bill.
   * Use it when: "One late fee per payment."
   * Left out: No limit
   * Guide: 18-fee-ledger
   */
  maxOccurrencesPerPeriod?: number;
  /**
   * How often in the life of the loan.
   * Use it when: Fees that are charged once.
   * Left out: No limit
   * Guide: 18-fee-ledger
   */
  maxOccurrencesLifetime?: number;
  /**
   * Refuses the fee when the payment came in full and only an older fee made it short.
   * Use it when: Late fees. For US consumer loans leave it on.
   * Left out: Off
   * Guide: 18-fee-ledger
   */
  antiPyramiding?: boolean;
  /**
   * Ways to pay for which this fee is never allowed.
   * Use it when: "No fee for AutoPay."
   * Left out: None
   * Guide: 18-fee-ledger
   */
  exemptChannels?: PaymentChannel[];
  /**
   * `true`: the fee is added to the principal. `false`: it stays next to it, unpaid, until a payment covers it.
   * Use it when: Always. Take it from the agreement.
   * Guide: 18-fee-ledger
   */
  capitalizesToPrincipal: boolean;
  /** For a fee that stays next to the principal: `true` means it bears interest while it is unpaid. A fee added to the principal bears interest anyway. Guide: 18-fee-ledger */
  accruesInterest: boolean;
  /**
   * A note.
   * Use it when: You want to keep the words of the agreement.
   * Left out: None
   * Guide: 18-fee-ledger
   */
  description?: string;
}

export interface FeeLedgerContract {
  /**
   * The first day of the loan. It must be the 1st of a month. The first bill is due one month later.
   * Use it when: Always. For a loan that starts on another day take the 1st from which its first bill is one month away.
   * Guide: 18-fee-ledger
   */
  startDate: string;
  /** The amount, $100 to $1,000,000. Guide: 18-fee-ledger */
  principalCents: number;
  /**
   * The rate, up to 36%.
   * Use it when: Give one.
   * Left out: 0%
   * Guide: 18-fee-ledger
   */
  annualRateBps?: number;
  /**
   * The rate, up to 36%.
   * Use it when: Give one.
   * Left out: 0%
   * Guide: 18-fee-ledger
   */
  annualRatePct?: number;
  /** Number of payments, 1 to 60. Guide: 18-fee-ledger */
  termMonths: number;
  /**
   * What a payment pays first.
   * Use it when: Always. Take it from the agreement.
   * Guide: 18-fee-ledger
   */
  waterfall: WaterfallOrder;
  /**
   * The fees the agreement knows. A fee with a code that is not in this list is refused.
   * Use it when: Always. Start with `BUILT_IN_FEE_CATALOG` or `mergeFeeRules([...])`.
   * Guide: 18-fee-ledger
   */
  feeRules: FeeRuleDefinition[];
}

/**
 * - `CASH_REFUND`: The customer gets the money. The principal stays.
 * - `CREDIT_TO_PRINCIPAL`: The principal goes down on the day of the refund.
 * - `BACKDATED_REVERSAL`: The same numbers as `CREDIT_TO_PRINCIPAL`; the word stays in the result. The interest is not corrected by itself: add an `interest_adjust`.
 * Guide: 18-fee-ledger
 */
export type FeeRefundMode = 'CASH_REFUND' | 'CREDIT_TO_PRINCIPAL' | 'BACKDATED_REVERSAL';
/**
 * - `FEE_REVERSAL_RETRO_INTEREST`: Marks the correction as part of a fee refund. The replay without the fee leaves it out.
 * - `RATE_CORRECTION`: A note. The correction also stays in the replay without the fee.
 * - `GOODWILL_CREDIT`: A note. The correction also stays in the replay without the fee.
 * - `ACCRUAL_CORRECTION`: A note. The correction also stays in the replay without the fee.
 * Guide: 18-fee-ledger
 */
export type InterestAdjustReason =
  | 'FEE_REVERSAL_RETRO_INTEREST'
  | 'RATE_CORRECTION'
  | 'GOODWILL_CREDIT'
  | 'ACCRUAL_CORRECTION';

export type FeeLedgerEvent = {
  /** Your number for the event. Each one only once. Guide: 18-fee-ledger */
  id: string;
  /** 1, 2, 3 and so on, without a gap. Guide: 18-fee-ledger */
  sequence: number;
  /** The day it counts. Dates may not go back. Guide: 18-fee-ledger */
  effectiveDate: string;
  /**
   * The number of the bill it belongs to: 1 is the first bill. A payment that comes late for bill 1 still has `period: 1`. Dates earlier than the start of `period` are refused.
   * Guide: 18-fee-ledger
   */
  period: number;
} & (
  | { type: 'payment'; amountCents: number; channel?: PaymentChannel }
  | { type: 'fee_assess'; feeCode: string; amountCents: number; channel?: PaymentChannel; reason?: string }
  | { type: 'fee_waive'; feeId: string; amountCents: number; reason?: string }
  | { type: 'fee_refund'; feeId: string; amountCents: number; mode: FeeRefundMode; reason?: string }
  | { type: 'interest_adjust'; amountCents: number; referenceFeeId?: string; reason: InterestAdjustReason }
);

export interface FeeLedgerInput {
  /** Always `'fee-ledger.v1'`. Guide: 18-fee-ledger */
  version: 'fee-ledger.v1';
  /** Your number of the loan. It only comes back in the result. Guide: 18-fee-ledger */
  loanId: string;
  /** The day of the check. Interest runs up to the last due date on or before it. No event may be later. Guide: 18-fee-ledger */
  asOf: string;
  /** The loan and its fee rules. Guide: 18-fee-ledger */
  contract: FeeLedgerContract;
  /**
   * What happened, in order.
   * Use it when: Always. An empty list is fine.
   * Guide: 18-fee-ledger
   */
  events: FeeLedgerEvent[];
}

export interface FeeInstance {
  /** The fee and its rule. Guide: 18-fee-ledger */
  feeId: string;
  /** The fee and its rule. Guide: 18-fee-ledger */
  feeCode: string;
  /** The fee and its rule. Guide: 18-fee-ledger */
  label: string;
  /** The fee and its rule. Guide: 18-fee-ledger */
  category: FeeCategory;
  /** The fee and its rule. Guide: 18-fee-ledger */
  period: number;
  /** The fee and its rule. Guide: 18-fee-ledger */
  assessedDate: string;
  /** The amount charged and the highest amount allowed. Guide: 18-fee-ledger */
  assessedCents: number;
  /** The amount charged and the highest amount allowed. Guide: 18-fee-ledger */
  expectedCapCents: number;
  /** From the rule. Guide: 18-fee-ledger */
  capitalizesToPrincipal: boolean;
  /** From the rule. Guide: 18-fee-ledger */
  accruesInterest: boolean;
  /** What became of it. Guide: 18-fee-ledger */
  paidCents: number;
  /** What became of it. Guide: 18-fee-ledger */
  waivedCents: number;
  /** What became of it. Guide: 18-fee-ledger */
  refundedCents: number;
  /** What became of it. Guide: 18-fee-ledger */
  remainingUnpaidCents: number;
  /** When and how it was given back, or `null`. Guide: 18-fee-ledger */
  reversedDate: string | null;
  /** When and how it was given back, or `null`. Guide: 18-fee-ledger */
  refundMode: FeeRefundMode | null;
}

export interface FeeLedgerStep {
  /** The event. Guide: 18-fee-ledger */
  sequence: number;
  /** The event. Guide: 18-fee-ledger */
  eventId: string;
  /** The event. Guide: 18-fee-ledger */
  effectiveDate: string;
  /** The event. Guide: 18-fee-ledger */
  period: number;
  /** The event. Guide: 18-fee-ledger */
  type: FeeLedgerEvent['type'];
  /** The step in words. Guide: 18-fee-ledger */
  summary: string;
  /** The principal before and after. Guide: 18-fee-ledger */
  openingPrincipalCents: number;
  /** Interest added by this payment: the months up to its bill that had not been counted yet. Guide: 18-fee-ledger */
  accruedInterestCents: number;
  /** Where the money went. For a refund or an interest correction in favor of the customer: what the principal went down by. Guide: 18-fee-ledger */
  allocatedInterestCents: number;
  /** Where the money went. For a refund or an interest correction in favor of the customer: what the principal went down by. Guide: 18-fee-ledger */
  allocatedFeesCents: number;
  /** Where the money went. For a refund or an interest correction in favor of the customer: what the principal went down by. Guide: 18-fee-ledger */
  allocatedPrincipalCents: number;
  /** How the fees changed: plus when charged, minus when paid, dropped or given back. Guide: 18-fee-ledger */
  feeDeltaCents: number;
  /** The amount of an `interest_adjust`. Guide: 18-fee-ledger */
  interestAdjustCents: number;
  /** The principal before and after. Guide: 18-fee-ledger */
  closingPrincipalCents: number;
  /** Fees still open after the event. Guide: 18-fee-ledger */
  closingUnpaidFeesCents: number;
  /** Principal of this payment that went to fees instead. This is what causes the extra interest. Guide: 18-fee-ledger */
  siphonedPrincipalCents: number;
}

export interface RetroactiveInterestAudit {
  /**
   * `true` when a paid fee was given back, or a fee that had been added to the principal was dropped in a later month. Otherwise the audit shows the loan as it is.
   * Guide: 18-fee-ledger
   */
  triggered: boolean;
  /** The fees that were taken back. Guide: 18-fee-ledger */
  reversedFeeIds: string[];
  /** The interest as it was charged, before corrections. Guide: 18-fee-ledger */
  actualInterestBeforeAdjustCents: number;
  /** The interest of the same loan without the fee. Guide: 18-fee-ledger */
  counterfactualInterestCents: number;
  /** The interest the fee has caused: as charged, minus without the fee. Guide: 18-fee-ledger */
  phantomInterestCents: number;
  /** The correction that makes it right. Minus means the customer gets it. Guide: 18-fee-ledger */
  requiredInterestAdjustmentCents: number;
  /** The corrections in your list. Guide: 18-fee-ledger */
  postedInterestAdjustmentCents: number;
  /** What is still missing. 0 is good, plus means the customer still pays for the fee. Guide: 18-fee-ledger */
  unremediatedInterestDeltaCents: number;
  /** The principal as it is, and without the fee. Guide: 18-fee-ledger */
  actualEndingPrincipalCents: number;
  /** The principal as it is, and without the fee. Guide: 18-fee-ledger */
  counterfactualEndingPrincipalCents: number;
  /** How much more the customer owes than without the fee, open interest included. Guide: 18-fee-ledger */
  endingBalanceDriftCents: number;
  /** `true` when both `unremediatedInterestDeltaCents` and `endingBalanceDriftCents` (adjusted for cash refunds) are 0. Guide: 18-fee-ledger */
  fullyRemediated: boolean;
}

/**
 * - `INVALID_INPUT`: The input can't be right: dates, numbers, ids.
 * - `RULE_VIOLATION`: The input is fine, the fee is not allowed.
 * - `UNSUPPORTED`: The version or the fee code is not known.
 * Guide: 18-fee-ledger
 */
export type FeeFailureStatus = 'INVALID_INPUT' | 'RULE_VIOLATION' | 'UNSUPPORTED';

/**
 * - `LOG_VERSION`: `version` is not `'fee-ledger.v1'`.
 * - `CONTRACT`: The loan is outside the limits, or an amount is not a positive whole number of cents.
 * - `CUSTOM_RULE`: A fee rule is not valid. The message says why.
 * - `EVENT_ORDER`: `sequence` has a gap or starts elsewhere.
 * - `EVENT_DATE`: A date goes back, or is after `asOf`.
 * - `DUPLICATE_ID`: Two events have the same `id`.
 * - `UNKNOWN_FEE_CODE`: No rule has this code.
 * - `UNKNOWN_FEE_REF`: `feeId` does not name a fee that was charged before.
 * - `FEE_PROHIBITED`: The rule says `PROHIBIT`.
 * - `EXEMPT_CHANNEL_FEE`: The fee is not allowed for this way to pay.
 * - `GRACE_PERIOD_ACTIVE`: The fee came within the grace days, or the bill was paid in full in time.
 * - `PERIOD_LIMIT_EXCEEDED`: More fees for one bill than allowed.
 * - `LIFETIME_LIMIT_EXCEEDED`: More fees than allowed in the life of the loan.
 * - `FEE_PYRAMIDING`: The bill was only short because an older fee was taken out of the payment.
 * - `FEE_EXCEEDS_CAP`: Higher than the rule allows.
 * - `WAIVER_EXCEEDS_UNPAID`: More is dropped than is unpaid.
 * - `REFUND_EXCEEDS_PAID`: More is given back than was paid.
 * - `NEGATIVE_BALANCE`: A credit is larger than the principal.
 * Guide: 18-fee-ledger
 */
export type FeeFailureCode =
  | 'LOG_VERSION'
  | 'CONTRACT'
  | 'CUSTOM_RULE'
  | 'EVENT_ORDER'
  | 'EVENT_DATE'
  | 'DUPLICATE_ID'
  | 'UNKNOWN_FEE_CODE'
  | 'UNKNOWN_FEE_REF'
  | 'FEE_PROHIBITED'
  | 'EXEMPT_CHANNEL_FEE'
  | 'GRACE_PERIOD_ACTIVE'
  | 'PERIOD_LIMIT_EXCEEDED'
  | 'LIFETIME_LIMIT_EXCEEDED'
  | 'FEE_PYRAMIDING'
  | 'FEE_EXCEEDS_CAP'
  | 'WAIVER_EXCEEDS_UNPAID'
  | 'REFUND_EXCEEDS_PAID'
  | 'NEGATIVE_BALANCE';

export type FeeLedgerResult =
  | {
      /** `'fee-ledger.v1'`. Guide: 18-fee-ledger */
      version: 'fee-ledger.v1';
      /** `'CALCULATED'`, or the kind of failure. Guide: 18-fee-ledger */
      status: FeeFailureStatus;
      /** What is wrong. Use this in your code. Guide: 18-fee-ledger */
      code: FeeFailureCode;
      /** The `sequence` and the `id` of the event. `at` is 0 when the contract or the date is wrong. Guide: 18-fee-ledger */
      at: number;
      /** The `sequence` and the `id` of the event. `at` is 0 when the contract or the date is wrong. Guide: 18-fee-ledger */
      eventId?: string;
      /** The rule, when the failure is about a fee. Guide: 18-fee-ledger */
      feeCode?: string;
      /** What is wrong, in words for a person. Guide: 18-fee-ledger */
      message: string;
      /** The highest amount allowed, and the amount in the event. Guide: 18-fee-ledger */
      expectedCapCents?: number;
      /** The highest amount allowed, and the amount in the event. Guide: 18-fee-ledger */
      attemptedCents?: number;
    }
  | {
      /** `'fee-ledger.v1'`. Guide: 18-fee-ledger */
      version: 'fee-ledger.v1';
      /** `'CALCULATED'`, or the kind of failure. Guide: 18-fee-ledger */
      status: 'CALCULATED';
      /** From your input. Guide: 18-fee-ledger */
      loanId: string;
      /** From your input. Guide: 18-fee-ledger */
      asOf: string;
      /** The monthly payment the library worked out. Guide: 18-fee-ledger */
      regularPaymentCents: number;
      /** From your input. Guide: 18-fee-ledger */
      waterfall: WaterfallOrder;
      /** One line per event. Guide: 18-fee-ledger */
      steps: FeeLedgerStep[];
      /** One line per fee, with what became of it. Guide: 18-fee-ledger */
      fees: FeeInstance[];
      /** The sums. `netInterestCents` is the interest with the corrections, `unappliedCashCents` is money above the whole debt. Guide: 18-fee-ledger */
      totals: {
        assessedFeesCents: number;
        paidFeesCents: number;
        waivedFeesCents: number;
        refundedFeesCents: number;
        unpaidFeesCents: number;
        accruedInterestCents: number;
        unpaidInterestCents: number;
        interestAdjustedCents: number;
        netInterestCents: number;
        principalPaidCents: number;
        endingPrincipalCents: number;
        unappliedCashCents: number;
      };
      /** The comparison with the loan without the refunded fees. Guide: 18-fee-ledger */
      retroactiveAudit: RetroactiveInterestAudit;
    };

export interface ServicerFeeStatement {
  /** The name of the other system, for the messages. Guide: 18-fee-ledger */
  source: string;
  /** The principal in the other system on `asOf`. Guide: 18-fee-ledger */
  reportedEndingPrincipalCents: number;
  /** All interest in the other system so far, corrections included. Guide: 18-fee-ledger */
  reportedTotalInterestCents: number;
  /** Fees charged minus those dropped and given back. Guide: 18-fee-ledger */
  reportedNetFeesCents: number;
  /** The interest corrections in the other system. Compared against the replay (a mismatch returns `SERVICER_DISCREPANCY`). Guide: 18-fee-ledger */
  reportedInterestAdjustCents: number;
}

export interface FeeComparisonVerdict {
  /**
   * `'CLEAN_MATCH'`: all right. `'SERVICER_DISCREPANCY'`: the statement differs. `'RETRO_INTEREST_UNREMEDIATED'`: a fee was given back, but the loan is not where it would be without the fee. `'POLICY_BLOCKED'`: a rule was broken, or the input is wrong; there are no numbers.
   * Guide: 18-fee-ledger
   */
  status: 'CLEAN_MATCH' | 'RETRO_INTEREST_UNREMEDIATED' | 'SERVICER_DISCREPANCY' | 'POLICY_BLOCKED';
  /** The verdict in a line. Guide: 18-fee-ledger */
  headline: string;
  /** Statement minus library. After a refunded fee the library's side is the loan without the fee. Guide: 18-fee-ledger */
  endingPrincipalDeltaCents: number | null;
  /** Statement minus library. After a refunded fee the library's side is the loan without the fee. Guide: 18-fee-ledger */
  interestDeltaCents: number | null;
  /** Statement minus library. After a refunded fee the library's side is the loan without the fee. Guide: 18-fee-ledger */
  netFeesDeltaCents: number | null;
  /** From the audit: interest the customer has still paid for a refunded fee. Guide: 18-fee-ledger */
  unremediatedInterestDeltaCents: number | null;
  /** Every difference in a sentence. Guide: 18-fee-ledger */
  findings: string[];
}

// --- Rounding, Calendar, Payoff, Timing, DSI, Servicing, Proofs ---

export interface RoundingComparisonRow {
  /** The value for `roundingMode`, and its name. Guide: 17-rounding-and-timing */
  mode: RoundingMode;
  /** The value for `roundingMode`, and its name. Guide: 17-rounding-and-timing */
  label: string;
  /** The result, and how far it is from the number. Guide: 17-rounding-and-timing */
  rounded: string;
  /** The result, and how far it is from the number. Guide: 17-rounding-and-timing */
  delta: string;
}

export interface RoundingComparisonReport {
  /** What you put in. Guide: 17-rounding-and-timing */
  input: string;
  /** What you put in. Guide: 17-rounding-and-timing */
  decimals: number;
  /** The number as a fraction. It proves that nothing was lost on the way in. Guide: 17-rounding-and-timing */
  exactNumerator: string;
  /** The number as a fraction. It proves that nothing was lost on the way in. Guide: 17-rounding-and-timing */
  exactDenominator: string;
  /** One line per rounding: Guide: 17-rounding-and-timing */
  rows: RoundingComparisonRow[];
}

export interface RoundingSimulationInput {
  /** Amount and number of monthly payments (1 to 360). Each month is one twelfth of a year. Guide: 17-rounding-and-timing */
  principalCents: number;
  /**
   * The rate.
   * Use it when: Give one.
   * Left out: 0%
   * Guide: 17-rounding-and-timing
   */
  annualRateBps?: number;
  /**
   * The rate.
   * Use it when: Give one.
   * Left out: 0%
   * Guide: 17-rounding-and-timing
   */
  annualRatePct?: number;
  /** Amount and number of monthly payments (1 to 360). Each month is one twelfth of a year. Guide: 17-rounding-and-timing */
  termMonths: number;
  /** The rounding of each month's interest (page 5). Guide: 17-rounding-and-timing */
  mode: RoundingMode;
  /** What happens to the fraction. Guide: 17-rounding-and-timing */
  residuePolicy: ResiduePolicy;
  /**
   * The signed payment.
   * Use it when: The contract states it.
   * Left out: Calculated
   * Guide: 17-rounding-and-timing
   */
  contractPaymentCents?: number;
}

export interface RoundingSimulationPeriod {
  /** The number of the month, the balance before and after, and the payment. Guide: 17-rounding-and-timing */
  period: number;
  /** The number of the month, the balance before and after, and the payment. Guide: 17-rounding-and-timing */
  openingCents: number;
  /** The interest before rounding, and what was charged. Guide: 17-rounding-and-timing */
  exactInterestMicroCents: number;
  /** The interest before rounding, and what was charged. Guide: 17-rounding-and-timing */
  billedInterestCents: number;
  /** Cents added from fractions this month, and the fraction carried on. Guide: 17-rounding-and-timing */
  flushedCents: number;
  /** Cents added from fractions this month, and the fraction carried on. Guide: 17-rounding-and-timing */
  residueMicroCents: number;
  /** The number of the month, the balance before and after, and the payment. Guide: 17-rounding-and-timing */
  principalCents: number;
  /** The number of the month, the balance before and after, and the payment. Guide: 17-rounding-and-timing */
  paymentCents: number;
  /** The number of the month, the balance before and after, and the payment. Guide: 17-rounding-and-timing */
  closingCents: number;
}

export interface RoundingSimulationReport {
  /** What you put in. Guide: 17-rounding-and-timing */
  mode: RoundingMode;
  /** What you put in. Guide: 17-rounding-and-timing */
  residuePolicy: ResiduePolicy;
  /** The payment, and all interest. Guide: 17-rounding-and-timing */
  regularPaymentCents: number;
  /** The payment, and all interest. Guide: 17-rounding-and-timing */
  totalInterestCents: number;
  /** How many whole cents came from collected fractions. Guide: 17-rounding-and-timing */
  totalFlushedCents: number;
  /** The fraction left at the end. 1,000,000 micro-cents are one cent. Guide: 17-rounding-and-timing */
  endingResidueMicroCents: number;
  /** One line per month: Guide: 17-rounding-and-timing */
  periods: RoundingSimulationPeriod[];
}

export interface ForensicsCandidate {
  /** One combination. Guide: 17-rounding-and-timing */
  mode: RoundingMode;
  /** One combination. Guide: 17-rounding-and-timing */
  residuePolicy: ResiduePolicy;
  /** Whether it fits every month. Guide: 17-rounding-and-timing */
  exactMatch: boolean;
  /** The largest difference in one month, and all of them together. Guide: 17-rounding-and-timing */
  maxAbsDeltaCents: number;
  /** The largest difference in one month, and all of them together. Guide: 17-rounding-and-timing */
  totalAbsDeltaCents: number;
}

export interface RoundingForensicsReport {
  /** What you put in. Guide: 17-rounding-and-timing */
  observedInterestCents: number[];
  /** All combinations that give every amount to the cent. Guide: 17-rounding-and-timing */
  exactMatches: ForensicsCandidate[];
  /** The nearest ones when none is exact. Guide: 17-rounding-and-timing */
  closestCandidates: ForensicsCandidate[];
  /** The result in a sentence. Guide: 17-rounding-and-timing */
  diagnosis: string;
}

export interface CalendarComparisonRow {
  /** The value to use in this library, and its usual name. Guide: 16-apr-and-single-calculations */
  convention: DayCountConvention;
  /** The value to use in this library, and its usual name. Guide: 16-apr-and-single-calculations */
  label: string;
  /** The days it counts, the days of its year, and the part of a year this makes. Guide: 16-apr-and-single-calculations */
  days: number;
  /** The days it counts, the days of its year, and the part of a year this makes. Guide: 16-apr-and-single-calculations */
  basisDays: string;
  /** The days it counts, the days of its year, and the part of a year this makes. Guide: 16-apr-and-single-calculations */
  yearFractionDecimal: string;
  /** The interest it gives. Guide: 16-apr-and-single-calculations */
  interestCents: number;
}

export interface CalendarComparisonReport {
  /** What you put in. Guide: 16-apr-and-single-calculations */
  startDate: string;
  /** What you put in. Guide: 16-apr-and-single-calculations */
  endDate: string;
  /** Real days, whole months, and whether a leap year is touched. Guide: 16-apr-and-single-calculations */
  actualDays: number;
  /** Real days, whole months, and whether a leap year is touched. Guide: 16-apr-and-single-calculations */
  monthsBetween: number;
  /** Real days, whole months, and whether a leap year is touched. Guide: 16-apr-and-single-calculations */
  crossesLeapYear: boolean;
  /** What you put in. Guide: 16-apr-and-single-calculations */
  principalCents: number;
  /** What you put in. Guide: 16-apr-and-single-calculations */
  annualRateBps: number;
  /** What you put in. Guide: 16-apr-and-single-calculations */
  roundingMode: RoundingMode;
  /** One line per day count: Guide: 16-apr-and-single-calculations */
  rows: CalendarComparisonRow[];
  /** The next due dates when the first date is the due day. It shows what happens at the end of a month. Guide: 16-apr-and-single-calculations */
  anchorSchedulePreview: string[];
}

export interface AdditivityRow {
  /** One line per day count, with its value and its usual name. Guide: 16-apr-and-single-calculations */
  convention: DayCountConvention;
  /** One line per day count, with its value and its usual name. Guide: 16-apr-and-single-calculations */
  label: string;
  /** Days of the first part, of the second, both together, and of the whole. Guide: 16-apr-and-single-calculations */
  daysAb: number;
  /** Days of the first part, of the second, both together, and of the whole. Guide: 16-apr-and-single-calculations */
  daysBc: number;
  /** Days of the first part, of the second, both together, and of the whole. Guide: 16-apr-and-single-calculations */
  daysSum: number;
  /** Days of the first part, of the second, both together, and of the whole. Guide: 16-apr-and-single-calculations */
  daysAc: number;
  /** Whether the days, and the parts of a year, add up. Guide: 16-apr-and-single-calculations */
  daysAdditive: boolean;
  /** Whether the days, and the parts of a year, add up. Guide: 16-apr-and-single-calculations */
  fractionAdditive: boolean;
}

export interface CalendarAdditivityReport {
  /** What you put in. Guide: 16-apr-and-single-calculations */
  startDate: string;
  /** What you put in. Guide: 16-apr-and-single-calculations */
  midDate: string;
  /** What you put in. Guide: 16-apr-and-single-calculations */
  endDate: string;
  /** One line per day count, with its value and its usual name. Guide: 16-apr-and-single-calculations */
  rows: AdditivityRow[];
}

export interface PayoffQuoteReport {
  /** What you put in, for your records. Guide: 11-payoff */
  lastPaymentDate: string;
  /** What you put in, for your records. Guide: 11-payoff */
  payoffDate: string;
  /** What you put in, for your records. Guide: 11-payoff */
  convention: DayCountConvention;
  /** What you put in, for your records. Guide: 11-payoff */
  roundingMode: RoundingMode;
  /** The days that were counted, by the rules of `convention`. Guide: 11-payoff */
  accrualDays: number;
  /** The parts of the payoff. Guide: 11-payoff */
  principalCents: number;
  /** The parts of the payoff. Guide: 11-payoff */
  unpaidFeesCents: number;
  /** The parts of the payoff. Guide: 11-payoff */
  accruedInterestCents: number;
  /** The interest of one day, in millionths of a cent. Guide: 11-payoff */
  perDiemMicroCents: number;
  /** The payoff. Guide: 11-payoff */
  totalPayoffCents: number;
}

export interface TimingEvaluationInput {
  /** The beginning and the end of the period. Guide: 17-rounding-and-timing */
  originationDate: string;
  /** The beginning and the end of the period. Guide: 17-rounding-and-timing */
  periodEndDate: string;
  /** When the payment came in: a day, or a day with time and offset like `2026-01-17T18:30:00-05:00`. It must lie in the period. Guide: 17-rounding-and-timing */
  paymentCapturedAt: string;
  /** The balance, and the payment. It pays interest first, then principal. Guide: 17-rounding-and-timing */
  principalCents: number;
  /** The balance, and the payment. It pays interest first, then principal. Guide: 17-rounding-and-timing */
  paymentAmountCents: number;
  /**
   * The rate.
   * Use it when: Give one.
   * Left out: 0%
   * Guide: 17-rounding-and-timing
   */
  annualRateBps?: number;
  /**
   * The rate.
   * Use it when: Give one.
   * Left out: 0%
   * Guide: 17-rounding-and-timing
   */
  annualRatePct?: number;
  /**
   * The time up to which a payment still counts for the same day (0 to 23, 0 to 59).
   * Use it when: Always. It matters only for `'CUTOFF_TIME_ROLLOVER'`.
   * Guide: 17-rounding-and-timing
   */
  cutoffHour: number;
  /**
   * The time up to which a payment still counts for the same day (0 to 23, 0 to 59).
   * Use it when: Always. It matters only for `'CUTOFF_TIME_ROLLOVER'`.
   * Guide: 17-rounding-and-timing
   */
  cutoffMinute: number;
  /**
   * Which of the two end days of the period bear interest.
   * Use it when: Always. Nearly every loan is `'DAY0_INCLUSIVE_HALF_OPEN'`.
   * Guide: 17-rounding-and-timing
   */
  accrualStart: AccrualStartConvention;
  /**
   * The time zone of your books, in minutes from UTC. New York in winter is `-300`.
   * Use it when: The payment has another offset, for example UTC. Late in the evening this moves it to another day.
   * Left out: The offset of `paymentCapturedAt`
   * Guide: 17-rounding-and-timing
   */
  ledgerTzOffsetMinutes?: number;
  /**
   * More days on which you do not work, as dates.
   * Use it when: Your company is closed on other days.
   * Left out: None
   * Guide: 17-rounding-and-timing
   */
  customHolidays?: string[];
  /**
   * Page 5.
   * Left out: `'ACTUAL_ACTUAL'`
   * Guide: 17-rounding-and-timing
   */
  convention?: DayCountConvention;
  /**
   * Whose holidays count (page 7).
   * Use it when: Payments run through the Federal Reserve: keep the default.
   * Left out: `'FEDERAL_RESERVE'`
   * Guide: 17-rounding-and-timing
   */
  holidayCalendar?: HolidayCalendar;
}

export interface TimingRuleOutcome {
  /** The rule, its name, and what it did here, in words. Guide: 17-rounding-and-timing */
  rule: EffectiveDateRule;
  /** The rule, its name, and what it did here, in words. Guide: 17-rounding-and-timing */
  label: string;
  /** The day from which the payment counts. Give this day to `evaluateServicingLoan`. Guide: 17-rounding-and-timing */
  effectiveDate: string;
  /** How much of the day had passed. Only for `'INTRADAY_PRO_RATA'`. Guide: 17-rounding-and-timing */
  intradayFractionPct: string;
  /** Days on the old balance, and on the new one. Guide: 17-rounding-and-timing */
  prePaymentDays: string;
  /** Days on the old balance, and on the new one. Guide: 17-rounding-and-timing */
  postPaymentDays: string;
  /** The interest of the period, and how much more than with the first rule. Guide: 17-rounding-and-timing */
  totalInterestCents: number;
  /** The interest of the period, and how much more than with the first rule. Guide: 17-rounding-and-timing */
  deltaVsZerothHourCents: number;
  /** The rule, its name, and what it did here, in words. Guide: 17-rounding-and-timing */
  notes: string;
}

export interface AccrualConventionRow {
  /** Which one, how many days bear interest, and the interest with the first rule. Guide: 17-rounding-and-timing */
  convention: AccrualStartConvention;
  /** The rule, its name, and what it did here, in words. Guide: 17-rounding-and-timing */
  label: string;
  /** Which one, how many days bear interest, and the interest with the first rule. Guide: 17-rounding-and-timing */
  totalDays: number;
  /** Which one, how many days bear interest, and the interest with the first rule. Guide: 17-rounding-and-timing */
  zerothHourInterestCents: number;
}

export interface TimingEvaluationReport {
  /** What you put in. Guide: 17-rounding-and-timing */
  originationDate: string;
  /** What you put in. Guide: 17-rounding-and-timing */
  periodEndDate: string;
  /** What you put in. Guide: 17-rounding-and-timing */
  paymentCapturedAt: string;
  /** The payment in the time zone of your books, and whether this moved it to another day. Guide: 17-rounding-and-timing */
  ledgerLocalTimestamp: string;
  /** The payment in the time zone of your books, and whether this moved it to another day. Guide: 17-rounding-and-timing */
  timezoneShiftedDate: boolean;
  /** What kind of day it was. Guide: 17-rounding-and-timing */
  capturedDateIsBusinessDay: boolean;
  /** What kind of day it was. Guide: 17-rounding-and-timing */
  capturedDateIsHoliday: boolean;
  /** What you put in. Guide: 17-rounding-and-timing */
  accrualStart: AccrualStartConvention;
  /** One line per rule: Guide: 17-rounding-and-timing */
  outcomes: TimingRuleOutcome[];
  /** What this payment would cost under each `accrualStart`: Guide: 17-rounding-and-timing */
  conventionMatrix: AccrualConventionRow[];
}

export interface TimingForensicsCandidate {
  /** One rule, its name, and the day it gives. Guide: 17-rounding-and-timing */
  rule: EffectiveDateRule;
  /** One rule, its name, and the day it gives. Guide: 17-rounding-and-timing */
  label: string;
  /** One rule, its name, and the day it gives. Guide: 17-rounding-and-timing */
  effectiveDate: string;
  /** The interest it gives, how far it is from yours, and whether it is the same. Guide: 17-rounding-and-timing */
  expectedInterestCents: number;
  /** The interest it gives, how far it is from yours, and whether it is the same. Guide: 17-rounding-and-timing */
  deltaCents: number;
  /** The interest it gives, how far it is from yours, and whether it is the same. Guide: 17-rounding-and-timing */
  exactMatch: boolean;
}

export interface TimingForensicsReport {
  /** What you put in. Guide: 17-rounding-and-timing */
  observedInterestCents: number;
  /** The rules that give this amount, and all rules, the nearest first. Guide: 17-rounding-and-timing */
  exactMatches: TimingForensicsCandidate[];
  /** The rules that give this amount, and all rules, the nearest first. Guide: 17-rounding-and-timing */
  candidates: TimingForensicsCandidate[];
  /** The result in a sentence, with hints when no rule fits. Guide: 17-rounding-and-timing */
  diagnosis: string;
}

export interface AccrualStretchLine {
  /** The stretch. `toDate` is not counted. Guide: 13-report */
  fromDate: string;
  /** The stretch. `toDate` is not counted. Guide: 13-report */
  toDate: string;
  /** The stretch. `toDate` is not counted. Guide: 13-report */
  days: number;
  /** The balance, the rate and the day count of the stretch. Guide: 13-report */
  principalCents: number;
  /** The balance, the rate and the day count of the stretch. Guide: 13-report */
  annualRateBps: number;
  /** The balance, the rate and the day count of the stretch. Guide: 13-report */
  annualRatePct?: number;
  /** The balance, the rate and the day count of the stretch. Guide: 13-report */
  convention: DayCountConvention;
  /** The interest of the stretch. Guide: 13-report */
  interestCents: number;
  /** What kind of stretch it is, in words. Guide: 13-report */
  note?: string;
}

export interface DsiRateSegment {
  /**
   * Changes of the rate, each with its first day.
   * Use it when: The rate changed.
   * Left out: None
   * Guide: 17-rounding-and-timing
   */
  effectiveDate: string;
  /**
   * The rate. In `rateChanges`: the new rate.
   * Use it when: Give one.
   * Left out: 0%
   * Guide: 17-rounding-and-timing
   */
  annualRateBps?: number;
  /**
   * The rate. In `rateChanges`: the new rate.
   * Use it when: Give one.
   * Left out: 0%
   * Guide: 17-rounding-and-timing
   */
  annualRatePct?: number;
}

export interface DsiReceipt {
  /** Of one payment: its name, day and amount. Guide: 17-rounding-and-timing */
  id: string;
  /** Of one payment: its name, day and amount. Guide: 17-rounding-and-timing */
  date: string;
  /** Of one payment: its name, day and amount. Guide: 17-rounding-and-timing */
  amountCents: number;
  /**
   * This payment pays principal only. The interest stays open.
   * Use it when: The customer asked for it.
   * Left out: `false`
   * Guide: 17-rounding-and-timing
   */
  principalOnly?: boolean;
}

export interface DsiInput {
  /** First day, amount, day count and rounding (page 5). Guide: 17-rounding-and-timing */
  startDate: string;
  /** First day, amount, day count and rounding (page 5). Guide: 17-rounding-and-timing */
  principalCents: number;
  /**
   * The rate. In `rateChanges`: the new rate.
   * Use it when: Give one.
   * Left out: 0%
   * Guide: 17-rounding-and-timing
   */
  annualRateBps?: number;
  /**
   * The rate. In `rateChanges`: the new rate.
   * Use it when: Give one.
   * Left out: 0%
   * Guide: 17-rounding-and-timing
   */
  annualRatePct?: number;
  /** First day, amount, day count and rounding (page 5). Guide: 17-rounding-and-timing */
  convention: DayCountConvention;
  /** First day, amount, day count and rounding (page 5). Guide: 17-rounding-and-timing */
  roundingMode: RoundingMode;
  /**
   * Changes of the rate, each with its first day.
   * Use it when: The rate changed.
   * Left out: None
   * Guide: 17-rounding-and-timing
   */
  rateChanges?: DsiRateSegment[];
  /** The payments: `id`, `date`, `amountCents`. What is more than the whole debt is not used and not reported. Guide: 17-rounding-and-timing */
  payments: DsiReceipt[];
  /**
   * The day up to which interest is counted. Not before the last payment.
   * Use it when: You want the payoff on a day.
   * Left out: The day of the last payment
   * Guide: 17-rounding-and-timing
   */
  asOf?: string;
  /**
   * When interest is rounded (page 5).
   * Use it when: The ledger rounds once per billing period.
   * Left out: `'PER_PAYMENT'`
   * Guide: 17-rounding-and-timing
   */
  interestRoundingRule?: DsiInterestRoundingRule;
  /**
   * The due dates (page 3). They matter for `'WITHIN_BILLING_PERIOD'` and `'ACTUAL_ACTUAL_ICMA'` only.
   * Use it when: With one of these two.
   * Left out: Every month on the start day
   * Guide: 17-rounding-and-timing
   */
  dueDay?: number;
  /** Optional first scheduled due date (`YYYY-MM-DD`, #62). */
  firstDueDate?: string;
  /** Optional explicit ordered list of billing due dates (`YYYY-MM-DD`, #62). */
  dueDates?: string[];
  /** Optional per-period due-date overrides (`period` is 1-based). Emits `UNUSED_DUE_DATE_OVERRIDE` if a period matches no bill. */
  dueDateOverrides?: ServicingDueDateOverride[];
  /**
   * Interest that was already open at the start.
   * Use it when: You begin in the middle of a loan.
   * Left out: 0
   * Guide: 17-rounding-and-timing
   */
  openingUnpaidInterestCents?: number;
}

export interface DsiStep {
  /** Which payment, its day and amount. Guide: 17-rounding-and-timing */
  id: string;
  /** Which payment, its day and amount. Guide: 17-rounding-and-timing */
  date: string;
  /** Days since the payment before, and the rate on that day. Guide: 17-rounding-and-timing */
  daysElapsed: number;
  /** The balance before, interest still open from before, and the new interest. Guide: 17-rounding-and-timing */
  openingPrincipalCents: number;
  /** The balance before, interest still open from before, and the new interest. Guide: 17-rounding-and-timing */
  openingUnpaidInterestCents: number;
  /** The balance before, interest still open from before, and the new interest. Guide: 17-rounding-and-timing */
  accruedInterestCents: number;
  /** Which payment, its day and amount. Guide: 17-rounding-and-timing */
  paymentCents: number;
  /** How the payment was split. Guide: 17-rounding-and-timing */
  appliedInterestCents: number;
  /** How the payment was split. Guide: 17-rounding-and-timing */
  appliedPrincipalCents: number;
  /** What is left after it. Guide: 17-rounding-and-timing */
  closingUnpaidInterestCents: number;
  /** What is left after it. Guide: 17-rounding-and-timing */
  closingPrincipalCents: number;
  /** Days since the payment before, and the rate on that day. Guide: 17-rounding-and-timing */
  effectiveRateBps: number;
  /** `true` when the payment did not cover the interest. The rest waits and earns no interest. Guide: 17-rounding-and-timing */
  shortfallCarried: boolean;
}

export interface DsiReport {
  /** What was used. Guide: 17-rounding-and-timing */
  startDate: string;
  /** What was used. Guide: 17-rounding-and-timing */
  asOf: string;
  /** What was used. Guide: 17-rounding-and-timing */
  convention: DayCountConvention;
  /** What was used. Guide: 17-rounding-and-timing */
  roundingMode: RoundingMode;
  /** The sums. Guide: 17-rounding-and-timing */
  totalAccruedInterestCents: number;
  /** The sums. Guide: 17-rounding-and-timing */
  totalPaidInterestCents: number;
  /** The sums. Guide: 17-rounding-and-timing */
  totalPaidPrincipalCents: number;
  /** What is owed on `asOf`: principal, interest, both. Guide: 17-rounding-and-timing */
  endingUnpaidInterestCents: number;
  /** What is owed on `asOf`: principal, interest, both. Guide: 17-rounding-and-timing */
  endingPrincipalCents: number;
  /** What is owed on `asOf`: principal, interest, both. Guide: 17-rounding-and-timing */
  payoffAsOfCents: number;
  /** One line per payment: Guide: 17-rounding-and-timing */
  steps: DsiStep[];
}

export interface DsiReamortInput {
  /** The loan: monthly, due on the start day, 1 to 360 payments. The payment is calculated. Guide: 17-rounding-and-timing */
  startDate: string;
  /** The day you look at the loan. Later payments are left out. Guide: 17-rounding-and-timing */
  asOfDate: string;
  /** The loan: monthly, due on the start day, 1 to 360 payments. The payment is calculated. Guide: 17-rounding-and-timing */
  principalCents: number;
  /**
   * The rate.
   * Use it when: Give one.
   * Left out: 0%
   * Guide: 17-rounding-and-timing
   */
  annualRateBps?: number;
  /**
   * The rate.
   * Use it when: Give one.
   * Left out: 0%
   * Guide: 17-rounding-and-timing
   */
  annualRatePct?: number;
  /** The loan: monthly, due on the start day, 1 to 360 payments. The payment is calculated. Guide: 17-rounding-and-timing */
  termMonths: number;
  /** The loan: monthly, due on the start day, 1 to 360 payments. The payment is calculated. Guide: 17-rounding-and-timing */
  convention: DayCountConvention;
  /** The loan: monthly, due on the start day, 1 to 360 payments. The payment is calculated. Guide: 17-rounding-and-timing */
  roundingMode: RoundingMode;
  /**
   * The rate changes and the payments, as for `replayDsiLoan`.
   * Use it when: The rate changed; payments came in.
   * Left out: None
   * Guide: 17-rounding-and-timing
   */
  rateChanges?: DsiRateSegment[];
  /**
   * The rate changes and the payments, as for `replayDsiLoan`.
   * Use it when: The rate changed; payments came in.
   * Left out: None
   * Guide: 17-rounding-and-timing
   */
  payments?: DsiReceipt[];
}

export interface DsiThreeViewRow {
  /** The number of the payment, the first day of its period and its due date. Guide: 17-rounding-and-timing */
  term: number;
  /** The number of the payment, the first day of its period and its due date. Guide: 17-rounding-and-timing */
  periodStart: string;
  /** The number of the payment, the first day of its period and its due date. Guide: 17-rounding-and-timing */
  dueDate: string;
  /** As signed. Guide: 17-rounding-and-timing */
  origStartBalanceCents: number;
  /** As signed. Guide: 17-rounding-and-timing */
  origInterestCents: number;
  /** As signed. Guide: 17-rounding-and-timing */
  origPrincipalCents: number;
  /** As signed. Guide: 17-rounding-and-timing */
  origPaymentCents: number;
  /** As signed. Guide: 17-rounding-and-timing */
  origEndBalanceCents: number;
  /** As really paid. `null` when nothing was paid. Guide: 17-rounding-and-timing */
  actualStartBalanceCents: number | null;
  /** As really paid. `null` when nothing was paid. Guide: 17-rounding-and-timing */
  actualInterestCents: number | null;
  /** As really paid. `null` when nothing was paid. Guide: 17-rounding-and-timing */
  actualPrincipalCents: number | null;
  /** As really paid. `null` when nothing was paid. Guide: 17-rounding-and-timing */
  actualEndBalanceCents: number | null;
  /** The days for which interest was paid, and the day of the last payment on it. Guide: 17-rounding-and-timing */
  actualDsiDays: number | null;
  /** The days for which interest was paid, and the day of the last payment on it. Guide: 17-rounding-and-timing */
  lastPaymentDate: string | null;
  /** From here on, with what is left spread over the payments that are left. Guide: 17-rounding-and-timing */
  reAmortizedStartBalanceCents: number;
  /** From here on, with what is left spread over the payments that are left. Guide: 17-rounding-and-timing */
  reAmortizedInterestCents: number;
  /** From here on, with what is left spread over the payments that are left. Guide: 17-rounding-and-timing */
  reAmortizedPrincipalCents: number;
  /** From here on, with what is left spread over the payments that are left. Guide: 17-rounding-and-timing */
  reAmortizedTotalPaymentCents: number;
  /** From here on, with what is left spread over the payments that are left. Guide: 17-rounding-and-timing */
  reAmortizedEndBalanceCents: number;
  /** The days of the period, and the interest of one day in micro-cents (1,000,000 are one cent). Guide: 17-rounding-and-timing */
  reAmortizedDsiDays: number;
  /**
   * Daily interest accrual in true micro-cents (`1_000_000` µ¢ = `1` cent = `10^-8` USD),
   * rounded with `ROUND_HALF_EVEN`, using the period's active effective rate and leap-year-aware
   * basis (`366`/`365`) for `ACTUAL_ACTUAL`/`THIRTY_ACTUAL` (matching `PayoffQuoteReport.perDiemMicroCents`).
   * Can exceed `Number.MAX_SAFE_INTEGER` (`2^53 - 1`) for multi-billion-dollar balances at high rates.
   */
  reAmortizedPerDiemMicroCents: number;
  /** Whether `asOfDate` lies in it, and whether it is late. Guide: 17-rounding-and-timing */
  isCurrentActiveTerm: boolean;
  /** Whether `asOfDate` lies in it, and whether it is late. Guide: 17-rounding-and-timing */
  isDelinquent: boolean;
  /** `'PAID'`, `'PARTIAL'` (some money came, not yet late), `'DELINQUENT'` (late), `'CURRENT'` (the running one), `'FUTURE'`. Guide: 17-rounding-and-timing */
  termStatus: 'PAID' | 'PARTIAL' | 'DELINQUENT' | 'CURRENT' | 'FUTURE';
}

export interface DsiReamortReport {
  /** What you put in. Guide: 17-rounding-and-timing */
  startDate: string;
  /** What you put in. Guide: 17-rounding-and-timing */
  asOfDate: string;
  /** What you put in. Guide: 17-rounding-and-timing */
  convention: DayCountConvention;
  /** What you put in. Guide: 17-rounding-and-timing */
  roundingMode: RoundingMode;
  /** The number of the payment period in which `asOfDate` lies. `null` before the start. Guide: 17-rounding-and-timing */
  currentActiveTerm: number | null;
  /** How many payments are done, and how many are late. Guide: 17-rounding-and-timing */
  delinquentTermCount: number;
  /** How many payments are done, and how many are late. Guide: 17-rounding-and-timing */
  paidTermCount: number;
  /** Interest owed on `asOfDate`. Guide: 17-rounding-and-timing */
  endingUnpaidInterestCents: number;
  /** All interest as planned, as it will be now, and the difference. Guide: 17-rounding-and-timing */
  originalTotalInterestCents: number;
  /** All interest as planned, as it will be now, and the difference. Guide: 17-rounding-and-timing */
  reAmortizedTotalInterestCents: number;
  /** All interest as planned, as it will be now, and the difference. Guide: 17-rounding-and-timing */
  interestDeltaCents: number;
  /** One line per payment: Guide: 17-rounding-and-timing */
  rows: DsiThreeViewRow[];
}

export interface ServicingDueDateOverride {
  /** The number of the bill, from 1. With `opening` (page 12), 1 is the first bill after the hand-over. Guide: 03-dates */
  period: number;
  /** The new due date of that bill. Guide: 03-dates */
  dueDate: string;
  /**
   * A note. It changes nothing.
   * Use it when: You want to keep the why.
   * Left out: No note
   * Guide: 03-dates
   */
  reason?: string;
}

export interface ServicingRateOverride {
  /** The first day that is charged at the new rate. Guide: 06-rates-payments-terms */
  effectiveDate: string;
  /**
   * The new rate. `annualRatePct` wins.
   * Use it when: Always one of them
   * Left out: 0%
   * Guide: 06-rates-payments-terms
   */
  annualRateBps?: number;
  /**
   * The new rate. `annualRatePct` wins.
   * Use it when: Always one of them
   * Left out: 0%
   * Guide: 06-rates-payments-terms
   */
  annualRatePct?: number;
  /**
   * A note.
   * Use it when: You want to name the reason.
   * Left out: Nothing
   * Guide: 06-rates-payments-terms
   */
  label?: string;
  /**
   * The day your system learned of the new rate. With `asKnownOnDate` you get the numbers as they were known on a day (page 3).
   * Use it when: You want to repeat an old statement.
   * Left out: Known from the start
   * Guide: 06-rates-payments-terms
   */
  enteredDate?: string;
  /** Bypass contract `rateFloorBps` (e.g., statutory SCRA or hardship cut). */
  ignoreFloor?: boolean;
  /** Bypass contract `rateCapBps`. */
  ignoreCap?: boolean;
  /** True when this rate step was disclosed at origination (included in `report.tila`, #211). */
  plannedAtOrigination?: boolean;
}

export interface ServicingPaymentOverride {
  /** The number of the bill, starting at 1. A number that matches no bill gives the warning `UNUSED_PAYMENT_OVERRIDE`. Guide: 06-rates-payments-terms */
  period: number;
  /** What is due on that bill. 0 is allowed. Guide: 06-rates-payments-terms */
  paymentCents: number;
  /**
   * A note.
   * Use it when: You want to name the reason.
   * Left out: Nothing
   * Guide: 06-rates-payments-terms
   */
  reason?: string;
  /** True when this payment override was disclosed at origination (included in `report.tila`, #211). */
  plannedAtOrigination?: boolean;
}

export interface ServicingBalanceMod {
  /** Your number for it. Guide: 09-changes */
  id: string;
  /** The day the principal moves. Guide: 09-changes */
  effectiveDate: string;
  /** Plus raises the principal, minus lowers it. Guide: 09-changes */
  amountCents: number;
  /**
   * A note.
   * Use it when: You want to name the reason.
   * Left out: Nothing
   * Guide: 09-changes
   */
  reason?: string;
  /**
   * The day your system learned of it (page 3).
   * Use it when: You want to repeat an old statement.
   * Left out: Known from `effectiveDate`
   * Guide: 09-changes
   */
  enteredDate?: string;
  /** True when this positive advance was planned and disclosed at origination (included in Reg Z Appendix J multi-advance APR and `amountFinancedCents`). */
  plannedAtOrigination?: boolean;
}

export interface ServicingFeeItem {
  /** The number of the bill, from 1. A fee on a skipped bill is not charged. Guide: 10-fees */
  period: number;
  /** The amount. Guide: 10-fees */
  feeCents: number;
  /**
   * A name for it.
   * Use it when: Always useful
   * Left out: Nothing
   * Guide: 10-fees
   */
  label?: string;
  /** Explicit Regulation Z finance-charge classification for TILA disclosures (#139, #145). When omitted, non-late per-term fees are treated as finance charges and a warning is emitted. */
  financeCharge?: boolean;
  /** Optional fee classification avoiding label-substring heuristics (#145). */
  kind?: DatedFeeKind;
}

export interface ServicingInterestAdjustment {
  /** Your number for the correction. Guide: 07-payments */
  id: string;
  /** The day it counts from. Guide: 07-payments */
  effectiveDate: string;
  /** Positive: the borrower owes more interest. Negative: a credit for the borrower. Guide: 07-payments */
  amountCents: number;
  /**
   * A note. It comes back in `report.interestAdjustments`.
   * Use it when: You want to name the reason.
   * Left out: Empty
   * Guide: 07-payments
   */
  reason?: string;
  /**
   * The day your system learned of it (page 3).
   * Use it when: You want to repeat an old statement.
   * Left out: Known from `effectiveDate`
   * Guide: 07-payments
   */
  enteredDate?: string;
}

export interface ServicingInterestAdjustmentRecord {
  /** The correction as you gave it. Guide: 13-report */
  id: string;
  /** The correction as you gave it. Guide: 13-report */
  effectiveDate: string;
  /** The correction as you gave it. Guide: 13-report */
  amountCents: number;
  /** The correction as you gave it. Guide: 13-report */
  reason: string;
  /** `false` when it is later than `snapshotDate`. Guide: 13-report */
  appliedAsOfSnapshot: boolean;
}

export interface ServicingDatedFee {
  /** Your number for the fee. Guide: 10-fees */
  id: string;
  /** The day it was charged. Guide: 10-fees */
  effectiveDate: string;
  /** The amount. Guide: 10-fees */
  amountCents: number;
  /**
   * What it was for. Only `LATE` fees are compared with `lateFeeRule`.
   * Use it when: It is not a late fee.
   * Left out: `'LATE'`
   * Guide: 10-fees
   */
  kind?: DatedFeeKind;
  /**
   * A note.
   * Use it when: You want to name the fee.
   * Left out: Nothing
   * Guide: 10-fees
   */
  label?: string;
  /**
   * The day the fee was dropped. Only the unpaid part goes away.
   * Use it when: A fee is taken off. If it was already paid, a waiver changes nothing and emits `WAIVED_FEE_ALREADY_PAID`: send the money back with a refund (page 8). To let the money count for the loan instead, as if there had been no fee, leave the fee out.
   * Left out: Not waived
   * Guide: 10-fees
   */
  waivedDate?: string;
  /**
   * The day your system learned of the waiver (page 3).
   * Use it when: You want to repeat an old statement.
   * Left out: The same as `waivedDate`
   * Guide: 10-fees
   */
  waiveEnteredDate?: string;
  /**
   * The day your system learned of the fee (page 3).
   * Use it when: You want to repeat an old statement.
   * Left out: Known from `effectiveDate`
   * Guide: 10-fees
   */
  enteredDate?: string;
  /** Optional bill due date (`YYYY-MM-DD`) this fee belongs to, overriding date-window matching in `lateFeeRule` (#124). */
  billDueDate?: string;
}

export interface ServicingOpeningUnpaidBill {
  /** The bill, and what is still missing on it. Guide: 12-hand-over */
  dueDate: string;
  /** The bill, and what is still missing on it. Guide: 12-hand-over */
  remainingCents: number;
  /**
   * How the missing amount is split.
   * Use it when: Always with `AMORTIZED`.
   * Left out: All of it counts as principal
   * Guide: 12-hand-over
   */
  remainingPrincipalCents?: number;
  /**
   * How the missing amount is split.
   * Use it when: Always with `AMORTIZED`.
   * Left out: All of it counts as principal
   * Guide: 12-hand-over
   */
  remainingInterestCents?: number;
  /** The day the bill counts as late from, when that is after its due date (a refund reopened it, #158). */
  pastDueSince?: string;
  /** True when this bill was satisfied for delinquency/late-fee status under `delinquencyThresholdPctBps` (Rule `L-1`) prior to handoff (#236). */
  delinquencySatisfied?: boolean;
  /**
   * What the bill still needs to count as paid under `delinquencyThresholdPctBps`, when that is less than `remainingCents`.
   * Use it when: An earlier payment counted for all of the bill before this one, so a part of it was free for this bill. `closingSnapshot` fills it in.
   * Left out: `remainingCents`
   * Guide: 12-hand-over
   */
  delinquencyRemainingCents?: number;
  /** Original scheduled `totalDueCents` before partial payment (or Rule `L-1` tolerance base for a woken `$0.00` maturity bill), preserved across handoffs (#259). */
  originalTotalDueCents?: number;
  /** Manual or auto `LATE` fee cents already charged for this bill before handoff (#319 Point 2). */
  chargedLateFeeCents?: number;
}

export interface ServicingOpeningSplitDelta {
  /** A day inside the open period, and how much the balance that bears interest changed on it. Guide: 12-hand-over */
  date: string;
  /** A day inside the open period, and how much the balance that bears interest changed on it. Guide: 12-hand-over */
  deltaCents: number;
}

export interface ServicingOpeningPrepaidPeriod {
  /** The billing period that was paid before its time. Guide: 12-hand-over */
  periodStart: string;
  /** The billing period that was paid before its time. Guide: 12-hand-over */
  dueDate: string;
  /** The balance of that period, and the interest that was paid for it. Guide: 12-hand-over */
  openingBalanceCents: number;
  /** The balance of that period, and the interest that was paid for it. Guide: 12-hand-over */
  paidInterestCents: number;
  /** `MONTHLY_ON_BALANCE`: the day of the early payment that charged this period ahead (#326). */
  chargedOn?: string;
  /** `AMORTIZED`: true when this prepaid future period is an interest-only period whose interest still lowers if later principal payments arrive before its due date (#381 Point 4). */
  interestOnly?: boolean;
}

export interface ServicingOpeningState {
  /** The day of the state. The payments of this day are in it, the interest of this day is not yet. Guide: 12-hand-over */
  asOf: string;
  /** Principal that is still owed, without money that was set aside. Guide: 12-hand-over */
  principalCents: number;
  /** Signed unpaid interest in cents; may be negative when interest credit exceeds owed interest or when waiting skip interest is carried in full across a handoff with `paidAheadCents` (#193). */
  unpaidInterestCents?: number;
  /**
   * Interest since the last due date, not yet on a bill.
   * Use it when: `MONTHLY_ON_BALANCE` and `AMORTIZED`, when you take over between two due dates.
   * Left out: 0
   * Guide: 12-hand-over
   */
  accruedSinceDueDateCents?: number;
  /**
   * The day up to which bills have charged interest: the last due date.
   * Use it when: Always together with `accruedSinceDueDateCents`. Without it, this interest can be counted twice after the next due date.
   * Left out: `asOf`
   * Guide: 12-hand-over
   */
  interestChargedThrough?: string;
  /** Cash already applied to bills from `nextDueDate` onward. With a pending `SKIP`, holds all money on bills from the skipped bill onward (#193). */
  paidAheadCents?: number;
  /** Unallocated borrower overpayment credit held on the account as of `asOf` (#350). */
  unallocatedOverpaymentCents?: number;
  /**
   * Fees that are owed.
   * Use it when: There are any.
   * Left out: 0
   * Guide: 12-hand-over
   */
  unpaidFeesCents?: number;
  /** Past-due or partially paid open bills carried across the handoff boundary. */
  unpaidBills?: ServicingOpeningUnpaidBill[];
  /** Next upcoming scheduled due date (empty string `""` when `paymentsLeft === 0`, e.g. past maturity). With a pending `SKIP`, this is the skipped bill at the latest (#193). */
  nextDueDate?: string;
  /** Remaining scheduled payments. With a pending `SKIP` with `extendTerm: true`, omits the payment added at the end by that skip (#193). */
  paymentsLeft: number;
  /**
   * The rate in force on `asOf`. It wins over the rate of the loan, with the warning `OPENING_RATE_OVERRIDES_CONTRACT_RATE` when they differ.
   * Use it when: The rate is no longer the one that was signed.
   * Left out: The rate of the loan
   * Guide: 12-hand-over
   */
  currentAnnualRatePct?: number;
  /**
   * The rate that comes back when a temporary one ends, and the day it ends.
   * Use it when: A temporary rate is running. Give both, next to `currentAnnualRatePct`.
   * Left out: The current rate stays
   * Guide: 12-hand-over
   */
  permanentAnnualRatePct?: number;
  /**
   * The rate that comes back when a temporary one ends, and the day it ends.
   * Use it when: A temporary rate is running. Give both, next to `currentAnnualRatePct`.
   * Left out: The current rate stays
   * Guide: 12-hand-over
   */
  temporaryRateUntil?: string;
  /**
   * No interest is counted until an `ACCRUAL_RESUME`.
   * Use it when: Interest is stopped on `asOf`.
   * Left out: `false`
   * Guide: 12-hand-over
   */
  accrualSuspended?: boolean;
  /**
   * The due day, or the two of `SEMI_MONTHLY`.
   * Use it when: The due day is the 29th, 30th or 31st and `nextDueDate` is in a short month.
   * Left out: `dueDay` and `dueDays` of the loan, else the day of `nextDueDate`
   * Guide: 12-hand-over
   */
  dueDay?: number;
  /** Where the open billing period began, its due day, and how a 31st counts in it. Guide: 12-hand-over */
  currentPeriodStart?: string;
  /** Where the open billing period began, its due day, and how a 31st counts in it. Guide: 12-hand-over */
  currentPeriodAnchorDay?: number;
  /** Where the open billing period began, its due day, and how a 31st counts in it. Guide: 12-hand-over */
  currentPeriodClamp31st?: boolean;
  /** Contractual scheduled principal balance at handoff (used to preserve the amortization curve across handoffs). */
  scheduledPrincipalCents?: number;
  /** Daily interest before rounding, as a fraction, and the cents already booked for it. Guide: 12-hand-over */
  accrualCarryExactNum?: string;
  /** Daily interest before rounding, as a fraction, and the cents already booked for it. Guide: 12-hand-over */
  accrualCarryExactDen?: string;
  /** Daily interest before rounding, as a fraction, and the cents already booked for it. Guide: 12-hand-over */
  accrualCarryBookedCents?: number;
  /**
   * How many bills from `nextDueDate` on ask only for interest.
   * Use it when: The loan is still in its interest-only time.
   * Left out: 0
   * Guide: 12-hand-over
   */
  interestOnlyPeriodsLeft?: number;
  /**
   * The due day, or the two of `SEMI_MONTHLY`.
   * Use it when: The due day is the 29th, 30th or 31st and `nextDueDate` is in a short month.
   * Left out: `dueDay` and `dueDays` of the loan, else the day of `nextDueDate`
   * Guide: 12-hand-over
   */
  dueDays?: [number, number];
  /**
   * Principal that waits without interest until the last bill (`SET_ASIDE`, page 9).
   * Use it when: There is any.
   * Left out: 0
   * Guide: 12-hand-over
   */
  setAsideCents?: number;
  /** Interest from a `SKIP` with `interest: 'NEXT_BILL'` waiting to be added to the next scheduled bill (#117). */
  nextBillDeferredInterestCents?: number;
  /** Interest from a `SKIP` with `interest: 'AT_END'` waiting to be added to the final scheduled bill (#117). */
  atEndDeferredInterestCents?: number;
  /** Mid-period balance split anchor date (`YYYY-MM-DD`) carried across `closingSnapshot -> opening` handoffs (#158). */
  currentPeriodSplitDate?: string;
  /** Pre-split accrued interest (`>= 0`, cents) through `currentPeriodSplitDate` for exact mid-month handoff (#158). */
  currentPeriodPreSplitInterestCents?: number;
  /** `MONTHLY_ON_BALANCE` (#216): pre-split accrued interest (`>= 0`, cents) through `currentPeriodSplitDate` under the whole-period day share (`segDays / (periodDays * periodsPerYear)`), emitted only when a split non-suspended whole period is handed off mid-period and it differs from `currentPeriodPreSplitInterestCents`. */
  currentPeriodPreSplitWholeShareInterestCents?: number;
  /** Principal earning interest from `currentPeriodSplitDate` forward on `AMORTIZED` mid-period handoffs (#158). */
  currentPeriodStubPrincipalCents?: number;
  /** `MONTHLY_ON_BALANCE` (#319 Point 3): exact dated mid-period balance split deltas inside the open billing period prior to `asOf`. */
  currentPeriodSplitDeltas?: ServicingOpeningSplitDelta[];
  /** Active regular payment as of `asOf` carried across `closingSnapshot -> opening` handoffs (#158). */
  regularPaymentCents?: number;
  /** Pure single-period scheduled interest of the first future bill when a mid-period balance/rate/modification change rebuilt it before handoff (all 3 billing models; #158, #193). */
  currentPeriodScheduledInterestCents?: number;
  /** `MONTHLY_ON_BALANCE` (#168): the rate the open month counts at when the contract rate changed inside that month. */
  currentPeriodAnnualRatePct?: number;
  /** `DAILY_SIMPLE_INTEREST` (#168): part of `unpaidInterestCents` earned since the last due date. */
  currentPeriodUnpaidInterestCents?: number;
  /** `DAILY_SIMPLE_INTEREST`: interest earned since the last due date that payments have already paid. If an agreement after the handoff skips the open month (`WAIVED`, `AT_END`), this part goes on principal, as on a loan that was never handed over. */
  currentPeriodPaidInterestCents?: number;
  /** `AMORTIZED` (#168 Case 8): future bills fully paid ahead of their due date before handoff. */
  prepaidFuturePeriods?: ServicingOpeningPrepaidPeriod[];
  /** Changes agreed before the handoff for a bill after it (#169). Carries pending `SKIP`, `TERM`, `PAYMENT`, `RATE` (`RECALCULATE` with future `firstDueDate`), active temporary `RATE` (`until > asOf`), deferred permanent `RATE`, and `DUE_DATE` for bills strictly after `nextDueDate` (#195). With a pending `SKIP`, `nextDueDate` stops at the skipped bill at the latest, `paidAheadCents` holds all money from there on, `paymentsLeft` omits extending skips' end bills, and non-`TERM`-created pending skips stay active alongside pending `TERM`/`RATE` (#193). */
  pendingChanges?: ServicingChange[];
  /** Payments that arrived on or before `asOf` and are held until their due date (`earlyInstallments: 'ON_DUE_DATE'`). They are in none of the amounts above; the next run books them on that day. One with the same `id` in `deposits` wins. */
  heldPayments?: ServicingDeposit[];
  /** With `originationFeeRebateMethod`: the first day of the loan as signed. The refund of the fee goes by the whole loan, not by what is left of it on `asOf`. */
  signedStartDate?: string;
  /** With `originationFeeRebateMethod`: all due dates of the loan before `nextDueDate`. */
  earlierDueDates?: string[];
  /** `MONTHLY_ON_BALANCE` with `regularPaymentsCountFrom: 'DUE_DATE'` (#178): billed principal already stepped out of the interest basis. */
  openBilledPrincipalCents?: number;
  /** `AMORTIZED`: interest that a correction added and that is on no bill yet. Guide: 12-hand-over */
  addedInterestCents?: number;
  /** `MONTHLY_ON_BALANCE`: billing frequency of the open transition period when a `FREQUENCY` change took effect mid-period. */
  currentPeriodPaymentFrequency?: PaymentFrequency;
  /** Active payment frequency in force as of `asOf` (e.g. after a `FREQUENCY` change), carried across handoffs (#187). */
  paymentFrequency?: PaymentFrequency;
  /** `MONTHLY_ON_BALANCE`: true when the open transition period (e.g. after mid-month `MODIFY`/`FREQUENCY`) is billed by days without a whole-period cap. */
  currentPeriodForcedByDays?: boolean;
  /** The same loan on `asOf` without any late fee. The next run works out its late fees on it (`lateFeeRule.antiPyramiding`, #293). */
  withoutLateFees?: ServicingOpeningState;
  /** Payment amount of the first post-handoff bill (`nextDueDate`) when it differs from `regularPaymentCents` (#381 Point 1). */
  currentPeriodPaymentCents?: number;
  /** Number of consecutive post-handoff bills starting at `nextDueDate` that use `currentPeriodPaymentCents` (defaults to `1`, #381). */
  currentPeriodPaymentCount?: number;
  /** With `delinquencyThresholdPctBps`: extra delinquency-status credit carried forward onto `nextDueDate` (and later bills) beyond `paidAheadCents` (#381 Point 2). */
  delinquencyPaidAheadCents?: number;
}

export type ServicingChange =
  | {
      /** Picks the change. Guide: 09-changes */
      type: 'SKIP';
      /**
       * Your number for it. The bills it touched name it in `bills[].changeIds`.
       * Use it when: Always. Unique in the list.
       * Guide: 09-changes
       */
      id: string;
      /**
       * The day it was agreed, not the bill it is for. Bills due before that day keep their amounts. A change with a date after `snapshotDate` is left out without a warning (page 3).
       * Guide: 09-changes
       */
      effectiveDate: string;
      /** The due date of the bill that is skipped. It has to be a due date of the loan. For two months, write two changes. Guide: 09-changes */
      dueDate: string;
      /**
       * What happens to the interest of the skipped month.
       * Use it when: The agreement says something else than the default.
       * Left out: `'NEXT_PAYMENTS'`
       * Guide: 09-changes
       */
      interest?: SkipInterestRule;
      /**
       * `true` adds a bill at the end for the skipped one. `false` keeps the end date, and the last bill takes the whole amount.
       * Use it when: The end date may not move.
       * Left out: `true`
       * Guide: 09-changes
       */
      extendTerm?: boolean;
      /**
       * The day your system learned of it (page 3).
       * Use it when: You want to repeat an old statement.
       * Left out: Known from `effectiveDate`
       * Guide: 09-changes
       */
      enteredDate?: string;
    }
  | {
      /** Picks the change. Guide: 09-changes */
      type: 'DUE_DATE';
      /**
       * Your number for it. The bills it touched name it in `bills[].changeIds`.
       * Use it when: Always. Unique in the list.
       * Guide: 09-changes
       */
      id: string;
      /**
       * The day it was agreed, not the bill it is for. Bills due before that day keep their amounts. A change with a date after `snapshotDate` is left out without a warning (page 3).
       * Guide: 09-changes
       */
      effectiveDate: string;
      /** The due date that moves. All bills after it move along. Guide: 09-changes */
      dueDate: string;
      /** The new date of that bill. Its period gets longer or shorter, and its interest follows the billing model. Guide: 09-changes */
      newDueDate: string;
      /** Optional monthly due day (1..=31) to carry forward on subsequent months (e.g. `31` when `newDueDate` falls on `2026-02-28`). */
      dueDay?: number;
      /**
       * The day your system learned of it (page 3).
       * Use it when: You want to repeat an old statement.
       * Left out: Known from `effectiveDate`
       * Guide: 09-changes
       */
      enteredDate?: string;
    }
  | {
      /** Picks the change. Guide: 09-changes */
      type: 'PAYMENT';
      /**
       * Your number for it. The bills it touched name it in `bills[].changeIds`.
       * Use it when: Always. Unique in the list.
       * Guide: 09-changes
       */
      id: string;
      /**
       * The day it was agreed, not the bill it is for. Bills due before that day keep their amounts. A change with a date after `snapshotDate` is left out without a warning (page 3).
       * Guide: 09-changes
       */
      effectiveDate: string;
      /** The new amount. Guide: 09-changes */
      paymentCents: number;
      /** The first bill with the new amount: the first one due on or after this date. Guide: 09-changes */
      firstDueDate: string;
      /**
       * The last bill with it. After that the old amount is back.
       * Use it when: The lower payment is for some months only.
       * Left out: It stays
       * Guide: 09-changes
       */
      lastDueDate?: string;
      /**
       * The day your system learned of it (page 3).
       * Use it when: You want to repeat an old statement.
       * Left out: Known from `effectiveDate`
       * Guide: 09-changes
       */
      enteredDate?: string;
    }
  | {
      /** Picks the change. Guide: 09-changes */
      type: 'RATE';
      /**
       * Your number for it. The bills it touched name it in `bills[].changeIds`.
       * Use it when: Always. Unique in the list.
       * Guide: 09-changes
       */
      id: string;
      /**
       * The day it was agreed, not the bill it is for. Bills due before that day keep their amounts. A change with a date after `snapshotDate` is left out without a warning (page 3).
       * Guide: 09-changes
       */
      effectiveDate: string;
      /**
       * The new rate. `annualRatePct` wins when both are there.
       * Use it when: Always one of them
       * Left out: Required (refused if both are missing)
       * Guide: 09-changes
       */
      annualRateBps?: number;
      /**
       * The new rate. `annualRatePct` wins when both are there.
       * Use it when: Always one of them
       * Left out: Required (refused if both are missing)
       * Guide: 09-changes
       */
      annualRatePct?: number;
      /**
       * The first day that is back at the old rate.
       * Use it when: The rate is lower for some months.
       * Left out: The rate stays
       * Guide: 09-changes
       */
      until?: string;
      /**
       * What happens to the payment.
       * Use it when: The agreement keeps the payment, or a law sets it.
       * Left out: `'RECALCULATE'`
       * Guide: 09-changes
       */
      payment?: RateChangePaymentRule;
      /**
       * The first bill with the recalculated payment. No effect with `payment: 'KEEP'`.
       * Use it when: The new payment starts later than the new rate.
       * Left out: The first bill due after `effectiveDate`
       * Guide: 09-changes
       */
      firstDueDate?: string;
      /** Bypass contract `rateFloorBps` (e.g., statutory SCRA or hardship cut). */
      ignoreFloor?: boolean;
      /** Bypass contract `rateCapBps`. */
      ignoreCap?: boolean;
      /**
       * The day your system learned of it (page 3).
       * Use it when: You want to repeat an old statement.
       * Left out: Known from `effectiveDate`
       * Guide: 09-changes
       */
      enteredDate?: string;
    }
  | {
      /** Picks the change. Guide: 09-changes */
      type: 'TERM';
      /**
       * Your number for it. The bills it touched name it in `bills[].changeIds`.
       * Use it when: Always. Unique in the list.
       * Guide: 09-changes
       */
      id: string;
      /**
       * The day it was agreed, not the bill it is for. Bills due before that day keep their amounts. A change with a date after `snapshotDate` is left out without a warning (page 3).
       * Guide: 09-changes
       */
      effectiveDate: string;
      /** How many payments are added at the end. Guide: 09-changes */
      addPayments: number;
      /**
       * `'KEEP'` keeps the amount. `'RECALCULATE'` spreads what is left over all payments.
       * Use it when: More time should mean a lower payment.
       * Left out: `'KEEP'`
       * Guide: 09-changes
       */
      payment?: TermChangePaymentRule;
      /**
       * The first bill with the recalculated payment.
       * Use it when: The new payment starts later.
       * Left out: The first bill due after `effectiveDate`
       * Guide: 09-changes
       */
      firstDueDate?: string;
      /**
       * The day your system learned of it (page 3).
       * Use it when: You want to repeat an old statement.
       * Left out: Known from `effectiveDate`
       * Guide: 09-changes
       */
      enteredDate?: string;
    }
  | {
      /** Picks the change. Guide: 09-changes */
      type: 'ACCRUAL_SUSPEND';
      /**
       * Your number for it. The bills it touched name it in `bills[].changeIds`.
       * Use it when: Always. Unique in the list.
       * Guide: 09-changes
       */
      id: string;
      /**
       * The day it was agreed, not the bill it is for. Bills due before that day keep their amounts. A change with a date after `snapshotDate` is left out without a warning (page 3).
       * Guide: 09-changes
       */
      effectiveDate: string;
      /**
       * A note. From `effectiveDate` on, the rate is 0% until an `ACCRUAL_RESUME`. The interest from before stays owed, and the bills stay due.
       * Use it when: Interest was stopped: a charge-off, a court order, a goodwill period.
       * Left out: Nothing
       * Guide: 09-changes
       */
      reason?: string;
      /**
       * The day your system learned of it (page 3).
       * Use it when: You want to repeat an old statement.
       * Left out: Known from `effectiveDate`
       * Guide: 09-changes
       */
      enteredDate?: string;
    }
  | {
      /** Picks the change. Guide: 09-changes */
      type: 'ACCRUAL_RESUME';
      /**
       * Your number for it. The bills it touched name it in `bills[].changeIds`.
       * Use it when: Always. Unique in the list.
       * Guide: 09-changes
       */
      id: string;
      /**
       * The day it was agreed, not the bill it is for. Bills due before that day keep their amounts. A change with a date after `snapshotDate` is left out without a warning (page 3).
       * Guide: 09-changes
       */
      effectiveDate: string;
      /**
       * A note. From `effectiveDate` on, the loan's own rate is back. Without a suspension before it, you get the warning `ACCRUAL_RESUME_NOT_SUSPENDED`.
       * Use it when: Interest starts again.
       * Left out: Nothing
       * Guide: 09-changes
       */
      reason?: string;
      /**
       * The day your system learned of it (page 3).
       * Use it when: You want to repeat an old statement.
       * Left out: Known from `effectiveDate`
       * Guide: 09-changes
       */
      enteredDate?: string;
    }
  | {
      /** Picks the change. Guide: 09-changes */
      type: 'FORGIVE';
      /**
       * Your number for it. The bills it touched name it in `bills[].changeIds`.
       * Use it when: Always. Unique in the list.
       * Guide: 09-changes
       */
      id: string;
      /**
       * The day it was agreed, not the bill it is for. Bills due before that day keep their amounts. A change with a date after `snapshotDate` is left out without a warning (page 3).
       * Guide: 09-changes
       */
      effectiveDate: string;
      /**
       * Takes this much off the principal, at most what is left. The regular payment stays, and the loan ends earlier.
       * Use it when: Part of the principal was dropped.
       * Left out: Nothing
       * Guide: 09-changes
       */
      principalCents?: number;
      /**
       * Takes this much off the unpaid interest. More than is owed waits and lowers the interest of the next bills.
       * Use it when: Interest was dropped after a complaint or an outage.
       * Left out: Nothing
       * Guide: 09-changes
       */
      interestCents?: number;
      /**
       * Takes this much off the unpaid fees, the oldest first. To drop one fee, use its `waivedDate` (page 10).
       * Use it when: Fees were dropped in one sum.
       * Left out: Nothing
       * Guide: 09-changes
       */
      feesCents?: number;
      /**
       * `true` drops everything that is left after the payments of that day, and the loan is closed.
       * Use it when: A settlement: "we accept $5,000 and close the account".
       * Left out: `false`
       * Guide: 09-changes
       */
      forgiveRemaining?: boolean;
      /**
       * A note.
       * Use it when: You want to name the reason.
       * Left out: Nothing
       * Guide: 09-changes
       */
      reason?: string;
      /**
       * The day your system learned of it (page 3).
       * Use it when: You want to repeat an old statement.
       * Left out: Known from `effectiveDate`
       * Guide: 09-changes
       */
      enteredDate?: string;
    }
  | {
      /** Picks the change. Guide: 09-changes */
      type: 'RE_AGE';
      /**
       * Your number for it. The bills it touched name it in `bills[].changeIds`.
       * Use it when: Always. Unique in the list.
       * Guide: 09-changes
       */
      id: string;
      /**
       * The day it was agreed, not the bill it is for. Bills due before that day keep their amounts. A change with a date after `snapshotDate` is left out without a warning (page 3).
       * Guide: 09-changes
       */
      effectiveDate: string;
      /** Whether missed bills move to new trailing bills at the end of the schedule. @default true */
      moveMissedToEnd?: boolean;
      /**
       * A note.
       * Use it when: You want to name the reason.
       * Left out: Nothing
       * Guide: 09-changes
       */
      reason?: string;
      /**
       * The day your system learned of it (page 3).
       * Use it when: You want to repeat an old statement.
       * Left out: Known from `effectiveDate`
       * Guide: 09-changes
       */
      enteredDate?: string;
    }
  | {
      /** Picks the change. Guide: 09-changes */
      type: 'CANCEL';
      /**
       * Your number for it. The bills it touched name it in `bills[].changeIds`.
       * Use it when: Always. Unique in the list.
       * Guide: 09-changes
       */
      id: string;
      /**
       * The day it was agreed, not the bill it is for. Bills due before that day keep their amounts. A change with a date after `snapshotDate` is left out without a warning (page 3).
       * Guide: 09-changes
       */
      effectiveDate: string;
      /**
       * A note. The loan is undone from its first day: nothing is owed, and everything the borrower paid is in `summary.unallocatedOverpaymentCents`, ready to be sent back.
       * Use it when: A rescission, or a purchase that was undone. For a loan that is only closed, use `FORGIVE`.
       * Left out: Nothing
       * Guide: 09-changes
       */
      reason?: string;
      /**
       * The day your system learned of it (page 3).
       * Use it when: You want to repeat an old statement.
       * Left out: Known from `effectiveDate`
       * Guide: 09-changes
       */
      enteredDate?: string;
    }
  | {
      /** Picks the change. Guide: 09-changes */
      type: 'ADD_TO_PRINCIPAL';
      /**
       * Your number for it. The bills it touched name it in `bills[].changeIds`.
       * Use it when: Always. Unique in the list.
       * Guide: 09-changes
       */
      id: string;
      /**
       * The day it was agreed, not the bill it is for. Bills due before that day keep their amounts. A change with a date after `snapshotDate` is left out without a warning (page 3).
       * Guide: 09-changes
       */
      effectiveDate: string;
      /**
       * How much unpaid interest becomes principal: cents, or `'ALL'`. From then on interest is charged on it. More than is there is cut, with the warning `ADD_TO_PRINCIPAL_CAPPED`.
       * Use it when: Always. Write 0 for fees only.
       * Guide: 09-changes
       */
      interestCents: AddToPrincipalAmount;
      /**
       * How much of the unpaid fees becomes principal: cents, or `'ALL'`.
       * Use it when: The agreement adds fees too.
       * Left out: 0
       * Guide: 09-changes
       */
      feesCents?: AddToPrincipalAmount;
      /**
       * A note.
       * Use it when: You want to name the reason.
       * Left out: Nothing
       * Guide: 09-changes
       */
      reason?: string;
      /**
       * The day your system learned of it (page 3).
       * Use it when: You want to repeat an old statement.
       * Left out: Known from `effectiveDate`
       * Guide: 09-changes
       */
      enteredDate?: string;
    }
  | {
      /** Picks the change. Guide: 09-changes */
      type: 'SET_ASIDE';
      /**
       * Your number for it. The bills it touched name it in `bills[].changeIds`.
       * Use it when: Always. Unique in the list.
       * Guide: 09-changes
       */
      id: string;
      /**
       * The day it was agreed, not the bill it is for. Bills due before that day keep their amounts. A change with a date after `snapshotDate` is left out without a warning (page 3).
       * Guide: 09-changes
       */
      effectiveDate: string;
      /**
       * Principal that waits without interest. It is part of the payoff.
       * Use it when: The agreement defers principal.
       * Left out: Nothing
       * Guide: 09-changes
       */
      principalCents?: number;
      /**
       * Unpaid interest that waits the same way.
       * Use it when: The agreement defers interest.
       * Left out: Nothing
       * Guide: 09-changes
       */
      interestCents?: number;
      /**
       * When it is due. There is one value, `'LAST_BILL'`.
       * Use it when: Never needed.
       * Left out: `'LAST_BILL'`
       * Guide: 09-changes
       */
      dueOn?: SetAsideDueOn;
      /**
       * A note.
       * Use it when: You want to name the reason.
       * Left out: Nothing
       * Guide: 09-changes
       */
      reason?: string;
      /**
       * The day your system learned of it (page 3).
       * Use it when: You want to repeat an old statement.
       * Left out: Known from `effectiveDate`
       * Guide: 09-changes
       */
      enteredDate?: string;
    }
  | {
      /** Picks the change. Guide: 09-changes */
      type: 'MODIFY';
      /**
       * Your number for it. The bills it touched name it in `bills[].changeIds`.
       * Use it when: Always. Unique in the list.
       * Guide: 09-changes
       */
      id: string;
      /**
       * The day it was agreed, not the bill it is for. Bills due before that day keep their amounts. A change with a date after `snapshotDate` is left out without a warning (page 3).
       * Guide: 09-changes
       */
      effectiveDate: string;
      /** The first bill of the new schedule. Guide: 09-changes */
      firstDueDate: string;
      /**
       * The new rate. `annualRatePct` wins when both are there.
       * Use it when: The rate changes.
       * Left out: The rate stays
       * Guide: 09-changes
       */
      annualRateBps?: number;
      /**
       * The new rate. `annualRatePct` wins when both are there.
       * Use it when: The rate changes.
       * Left out: The rate stays
       * Guide: 09-changes
       */
      annualRatePct?: number;
      /**
       * How many payments it has.
       * Use it when: The agreement names the number.
       * Left out: Follows from `paymentCents`
       * Guide: 09-changes
       */
      payments?: number;
      /**
       * The new payment. With `payments` as well, the last bill takes the difference.
       * Use it when: The agreement names the amount.
       * Left out: Calculated from `payments`
       * Guide: 09-changes
       */
      paymentCents?: number;
      /**
       * What happens to the interest that is unpaid on that day.
       * Use it when: The agreement does not simply keep it.
       * Left out: `'KEEP'`
       * Guide: 09-changes
       */
      unpaidInterest?: ModifyUnpaidInterestRule;
      /**
       * What happens to the missed bills.
       * Use it when: The new agreement replaces them.
       * Left out: `'KEEP'`
       * Guide: 09-changes
       */
      pastDueBills?: ModifyPastDueBillsRule;
      /**
       * Principal that waits without interest until the last bill, as with `SET_ASIDE`.
       * Use it when: The agreement defers principal.
       * Left out: 0
       * Guide: 09-changes
       */
      setAsideCents?: number;
      /** Bypass contract `rateFloorBps` when `MODIFY` sets a rate. */
      ignoreFloor?: boolean;
      /** Bypass contract `rateCapBps` when `MODIFY` sets a rate. */
      ignoreCap?: boolean;
      /**
       * A note.
       * Use it when: You want to name the reason.
       * Left out: Nothing
       * Guide: 09-changes
       */
      reason?: string;
      /**
       * The day your system learned of it (page 3).
       * Use it when: You want to repeat an old statement.
       * Left out: Known from `effectiveDate`
       * Guide: 09-changes
       */
      enteredDate?: string;
    }
  | {
      /** Picks the change. Guide: 09-changes */
      type: 'FREQUENCY';
      /**
       * Your number for it. The bills it touched name it in `bills[].changeIds`.
       * Use it when: Always. Unique in the list.
       * Guide: 09-changes
       */
      id: string;
      /**
       * The day it was agreed, not the bill it is for. Bills due before that day keep their amounts. A change with a date after `snapshotDate` is left out without a warning (page 3).
       * Guide: 09-changes
       */
      effectiveDate: string;
      /**
       * The day your system learned of it (page 3).
       * Use it when: You want to repeat an old statement.
       * Left out: Known from `effectiveDate`
       * Guide: 09-changes
       */
      enteredDate?: string;
      /** The new rhythm (page 6). Guide: 09-changes */
      paymentFrequency: PaymentFrequency;
      /** The first bill in the new rhythm, after `effectiveDate`. Bills due before `effectiveDate` stay. Guide: 09-changes */
      firstDueDate: string;
      /**
       * The day of the month for later bills.
       * Use it when: The new rhythm is `'MONTHLY'` and bills fall on the 29th to 31st.
       * Left out: The day of `firstDueDate`
       * Guide: 09-changes
       */
      dueDay?: number;
      /**
       * The two days of the month.
       * Use it when: The new rhythm is `'SEMI_MONTHLY'`.
       * Left out: Taken from `firstDueDate`
       * Guide: 09-changes
       */
      dueDays?: [number, number];
      /**
       * The number of payments in the new rhythm.
       * Use it when: The agreement names it.
       * Left out: As many as fit until the old end date
       * Guide: 09-changes
       */
      payments?: number;
      /**
       * `'RECALCULATE'`: a new level payment that ends the loan at about the same time. `'KEEP'`: the old amount, now at the new rhythm.
       * Use it when: The borrower wants to pay the same amount more often and finish early.
       * Left out: `'RECALCULATE'`
       * Guide: 09-changes
       */
      payment?: TermChangePaymentRule;
      /**
       * The new amount. The number of payments follows from it.
       * Use it when: The agreement names it.
       * Left out: Calculated
       * Guide: 09-changes
       */
      paymentCents?: number;
      /**
       * A note.
       * Use it when: You want to name the reason.
       * Left out: Nothing
       * Guide: 09-changes
       */
      reason?: string;
    };

export interface ServicingWarning {
  /** What it is about. Page 22 lists all codes and what to do. Guide: 13-report */
  code: string;
  /** The change, payment or fee it is about, and its day, when there is one. Guide: 13-report */
  id?: string;
  /** The change, payment or fee it is about, and its day, when there is one. Guide: 13-report */
  date?: string;
  /** The warning in a sentence. It can change from version to version, so test `code` and not this text. Guide: 13-report */
  message: string;
}

export interface ServicingLateFeeCalculation {
  /**
   * The kind of calculation.
   * Use it when: Always write it. Giving `flatCents` without `mode: 'FLAT_CENTS'`, or omitting `rateBps`/`ratePct` on percentage modes, is refused.
   * Left out: `'PERCENT_OF_UNPAID'`
   * Guide: 10-fees
   */
  mode?: LateFeeCalcMode;
  /**
   * The amount for `FLAT_CENTS`.
   * Use it when: "$15"
   * Left out: 0
   * Guide: 10-fees
   */
  flatCents?: number;
  /**
   * The percentage: `ratePct: 5` or `rateBps: 500` is 5%. `ratePct` wins when both are there.
   * Use it when: "5% of ..."
   * Left out: 0
   * Guide: 10-fees
   */
  rateBps?: number;
  /**
   * The percentage: `ratePct: 5` or `rateBps: 500` is 5%. `ratePct` wins when both are there.
   * Use it when: "5% of ..."
   * Left out: 0
   * Guide: 10-fees
   */
  ratePct?: number;
  /**
   * The fee is at least, or at most, this.
   * Use it when: "5%, but not less than $5 and not more than $25"
   * Left out: No limit
   * Guide: 10-fees
   */
  minCents?: number;
  /**
   * The fee is at least, or at most, this.
   * Use it when: "5%, but not less than $5 and not more than $25"
   * Left out: No limit
   * Guide: 10-fees
   */
  maxCents?: number;
}

export interface ServicingLateFeeRule {
  /**
   * The days after the due date on which a payment is still in time. With 15, a bill of March 1 can be paid until March 16, and the fee is charged on March 17.
   * Guide: 10-fees
   */
  graceDays: number;
  /**
   * If the last day of grace is a weekend or a holiday, the next business day still counts.
   * Use it when: The agreement or the state law says so.
   * Left out: `false`
   * Guide: 10-fees
   */
  extendGraceToBusinessDay?: boolean;
  /** Holiday calendar used when `extendGraceToBusinessDay` is true (defaults to `'FEDERAL_RESERVE'`). */
  holidayCalendar?: HolidayCalendar;
  /** Optional custom holiday dates (`YYYY-MM-DD`) treated as non-business days when `extendGraceToBusinessDay` is true. */
  customHolidays?: string[];
  /** How the amount is worked out. Guide: 10-fees */
  calculation: ServicingLateFeeCalculation;
  /**
   * 1, or 0 to switch the rule off.
   * Use it when: You want to keep the rule in the input without using it.
   * Left out: 1
   * Guide: 10-fees
   */
  maxOccurrencesPerPeriod?: number;
  /**
   * `true`: a bill that is only open because an earlier late fee took part of a payment gets no late fee.
   * Use it when: Leave it on for US consumer loans.
   * Left out: `true`
   * Guide: 10-fees
   */
  antiPyramiding?: boolean;
  /**
   * `true` charges the fees that are owed and missing. They get an `id` such as `AUTO_LATE_2026-03-01`.
   * Use it when: You have no fees yet, or want to see the loan as it should be.
   * Left out: `false`: only the check in `report.lateFees`
   * Guide: 10-fees
   */
  applyToLoan?: boolean;
  /**
   * A skipped bill is $0 and never gets a late fee. This only matters when the last bill is skipped without a new one: it stays due, and `true` allows its fee.
   * Use it when: Rarely needed
   * Left out: `false`
   * Guide: 10-fees
   */
  assessOnSkipped?: boolean;
  /**
   * `true` charges late fees while interest is suspended (`ACCRUAL_SUSPEND`).
   * Use it when: The agreement keeps them.
   * Left out: `false`
   * Guide: 10-fees
   */
  assessWhileSuspended?: boolean;
}

export interface ServicingLateFeeCheck {
  /** The bill. Guide: 10-fees */
  billNo: number;
  /** The bill. Guide: 10-fees */
  dueDate: string;
  /** The last day to pay without a fee, and the day the fee is charged. After a returned payment it can be the day of the return. Guide: 10-fees */
  lastGraceDate: string;
  /** The last day to pay without a fee, and the day the fee is charged. After a returned payment it can be the day of the return. Guide: 10-fees */
  feeDate: string;
  /** What was open after the grace days. Guide: 10-fees */
  unpaidDueCents: number;
  /** What the rule says, and what `fees` has. Guide: 10-fees */
  expectedFeeCents: number;
  /** What the rule says, and what `fees` has. Guide: 10-fees */
  chargedFeeCents: number;
  /**
   * `MATCHES`: right. `MISSING`: a fee is owed and was not charged. `TOO_HIGH`: more was charged than the rule allows. `NOT_DUE`: charged, but the bill was paid in time. The last two are the ones to correct.
   * Guide: 10-fees
   */
  status: 'MATCHES' | 'MISSING' | 'TOO_HIGH' | 'NOT_DUE';
}

export interface ServicingAmountAsked {
  /**
   * Your number for the statement. It comes back in the result.
   * Use it when: You check many.
   * Left out: Nothing
   * Guide: 10-fees
   */
  id?: string;
  /** The day of the statement. Payments of that day don't count yet. Guide: 10-fees */
  date: string;
  /**
   * The due date printed on it. The bill due then is counted in.
   * Use it when: The statement was sent before the due date, as most are.
   * Left out: Only what is due on or before `date` counts
   * Guide: 10-fees
   */
  dueDate?: string;
  /** What the statement asked for. Guide: 10-fees */
  amountCents: number;
}

export interface ServicingAmountAskedCheck {
  /** The statement, as you gave it. Guide: 10-fees */
  id?: string;
  /** The statement, as you gave it. Guide: 10-fees */
  date: string;
  /** The statement, as you gave it. Guide: 10-fees */
  dueDate?: string;
  /** The statement, as you gave it. Guide: 10-fees */
  askedCents: number;
  /** What was due: open bills up to that date, and unpaid fees. Guide: 10-fees */
  expectedCents: number;
  /** Asked minus expected. Guide: 10-fees */
  differenceCents: number;
  /** `MATCHES`, `TOO_LOW` or `TOO_HIGH`. Guide: 10-fees */
  status: 'MATCHES' | 'TOO_LOW' | 'TOO_HIGH';
  /**
   * Only there when the library knows it. `LATE_FEE_COUNTED_ON_BILL`: the statement asked for too little, by exactly the fee money that was already paid. The other system counted that money twice, on the fee and on the bill.
   * Guide: 10-fees
   */
  cause?: 'LATE_FEE_COUNTED_ON_BILL' | string;
}

export interface ServicingModificationRecord {
  /** Which `MODIFY` it is, and where its schedule begins. Guide: 13-report */
  id: string;
  /** Which `MODIFY` it is, and where its schedule begins. Guide: 13-report */
  effectiveDate: string;
  /** Which `MODIFY` it is, and where its schedule begins. Guide: 13-report */
  firstDueDate: string;
  /** The balance that bears interest from then on, what waits, and the rate. Guide: 13-report */
  newPrincipalCents: number;
  /** The balance that bears interest from then on, what waits, and the rate. Guide: 13-report */
  setAsideCents: number;
  /** The balance that bears interest from then on, what waits, and the rate. Guide: 13-report */
  annualRatePct: number;
  /** The new payment, how many, the last one, and when. Compare these with the signed agreement. Guide: 13-report */
  paymentCents: number;
  /** The new payment, how many, the last one, and when. Compare these with the signed agreement. Guide: 13-report */
  payments: number;
  /** The new payment, how many, the last one, and when. Compare these with the signed agreement. Guide: 13-report */
  lastDueDate: string;
  /** The new payment, how many, the last one, and when. Compare these with the signed agreement. Guide: 13-report */
  lastPaymentCents: number;
  /** The interest of the new schedule if it is paid on time. Guide: 13-report */
  totalRemainingInterestCents: number;
}

/**
 * - `CASH_REFUND`: The payment stays as it was until `effectiveDate`. From then on the loan looks as if only the rest had been paid. No bill gets late before that day.
 * - `BACKDATED_REVERSAL`: Lowers the payment from the day it was made. Interest and lateness are counted again from there.
 * - `REVERSAL`: Another name for `BACKDATED_REVERSAL`. The report always says `BACKDATED_REVERSAL`.
 * Guide: 08-returns-and-refunds
 */
export type RefundMode = 'CASH_REFUND' | 'BACKDATED_REVERSAL' | 'REVERSAL';

/**
 * - `NONE`: The fee is earned on the first day.
 * - `PRO_RATA_TIME`: Gives back the share of the days that are left.
 * - `RULE_OF_78`: Gives back the share of the sum of the months that are left. The first months count most, so the borrower gets less.
 * Guide: 11-payoff
 */
export type OriginationFeeRebateMethod = 'NONE' | 'PRO_RATA_TIME' | 'RULE_OF_78';

export interface ServicingRefund {
  /** Your number for the refund. Guide: 08-returns-and-refunds */
  id: string;
  /** The day the money went out. Guide: 08-returns-and-refunds */
  effectiveDate: string;
  /** How much was sent back, as a positive number. Guide: 08-returns-and-refunds */
  amountCents: number;
  /**
   * A note.
   * Use it when: You want to name the reason.
   * Left out: Empty
   * Guide: 08-returns-and-refunds
   */
  reason?: string;
  /**
   * The day your system learned of the refund (page 3).
   * Use it when: You want to repeat an old statement.
   * Left out: Known from `effectiveDate`
   * Guide: 08-returns-and-refunds
   */
  enteredDate?: string;
  /** Forward-dated `'CASH_REFUND'` (default) vs `'BACKDATED_REVERSAL'` from the original deposit's effective date. */
  mode?: RefundMode;
}

export interface ServicingDeposit {
  /** Your number for the payment. It has to be unique, and the report uses it. Guide: 07-payments */
  id: string;
  /**
   * The day the payment counts from. Interest stops on that money on this day.
   * Use it when: Always. Take the day the agreement credits a payment, usually the day it was received, not the day it cleared.
   * Guide: 07-payments
   */
  effectiveDate: string;
  /**
   * A note: it changes no number. To count a payment from the day it cleared, put that day into `effectiveDate`.
   * Use it when: You want to keep the date with the payment.
   * Left out: Nothing
   * Guide: 07-payments
   */
  clearingDate?: string;
  /** The whole amount that came in, before any refund. Guide: 07-payments */
  amountCents: number;
  /**
   * Notes. They come back in `report.depositTraces`.
   * Use it when: You want to find the payment again.
   * Left out: Empty
   * Guide: 07-payments
   */
  channel?: string;
  /**
   * `false` takes the entry out of every report, also for earlier days.
   * Use it when: A payment that was entered by mistake.
   * Left out: `true`
   * Guide: 08-returns-and-refunds
   */
  active?: boolean;
  /**
   * `true` turns the entry around: it is money out, on `effectiveDate`.
   * Use it when: Money went back and you don't know which payment it belongs to, or it is the overpayment of a loan that is paid off.
   * Left out: `false`
   * Guide: 08-returns-and-refunds
   */
  isAdhocRefund?: boolean;
  /**
   * Parts of this payment, or all of it, that you sent back. Together not more than the payment.
   * Use it when: You returned money.
   * Left out: Nothing was sent back
   * Guide: 08-returns-and-refunds
   */
  refunds?: ServicingRefund[];
  /**
   * Notes. They come back in `report.depositTraces`.
   * Use it when: You want to find the payment again.
   * Left out: Empty
   * Guide: 07-payments
   */
  note?: string;
  /**
   * The day the bank sent the payment back. Reports for earlier days still count the payment. From this day on it is gone, back to the day it was paid.
   * Use it when: A returned or failed payment.
   * Left out: The payment was good
   * Guide: 08-returns-and-refunds
   */
  returnedDate?: string;
  /**
   * The day your system learned of the return. With `asKnownOnDate` (page 3) you get the numbers as they were known on a day.
   * Use it when: The bank's news came later than its date.
   * Left out: The same as `returnedDate`
   * Guide: 08-returns-and-refunds
   */
  returnEnteredDate?: string;
  /**
   * The day your system learned of the payment. With `asKnownOnDate` (page 3) you get the numbers as they were known on a day.
   * Use it when: You want to repeat an old statement.
   * Left out: Known from `effectiveDate`
   * Guide: 07-payments
   */
  enteredDate?: string;
  /**
   * Which parts this one payment may pay, and in which order: `['PRINCIPAL']`, or for example `['INTEREST', 'PRINCIPAL', 'FEES']`. A part that is not in the list gets nothing. `['PRINCIPAL']` lowers the balance and does not pay a bill.
   * Use it when: The borrower or the agreement says what the payment is for, such as "extra to principal".
   * Left out: The order of the loan
   * Guide: 07-payments
   */
  applyTo?: Array<'FEES' | 'INTEREST' | 'PRINCIPAL'>;
  /**
   * What happens to the money above the bills that are due, for this payment. It goes ahead of `convertExcessToPrincipal`.
   * Use it when: One payment is treated in another way than the rest.
   * Left out: The rule of the loan
   * Guide: 07-payments
   */
  excessTo?: DepositExcessPolicy;
  /**
   * `earlyPaymentWindowDays` of the loan (page 4) for this payment only. Monthly model only.
   * Use it when: The borrower asked to have an early payment counted as the next bill, or as extra money.
   * Left out: The rule of the loan
   * Guide: 07-payments
   */
  earlyPaymentWindowDays?: number;
  /** Optional per-deposit override (`'WHOLE' | 'BY_DAYS'`) for mid-month extra principal pricing under `MONTHLY_ON_BALANCE`. */
  extraPrincipalRule?: PartialMonthMode;
}

export interface ServicingLoanInput {
  /**
   * Your names for the loan. They come back as `loanId` and `loanName`. No effect on the numbers.
   * Use it when: Always. Use a number of your own, not a person's name: both end up in reports and logs.
   * Guide: 06-rates-payments-terms
   */
  id: string;
  /**
   * Your names for the loan. They come back as `loanId` and `loanName`. No effect on the numbers.
   * Use it when: Always. Use a number of your own, not a person's name: both end up in reports and logs.
   * Guide: 06-rates-payments-terms
   */
  name: string;
  /**
   * A note in the input. It does not come back in the report.
   * Use it when: You want to keep a remark with the loan.
   * Left out: Nothing
   * Guide: 06-rates-payments-terms
   */
  description?: string;
  /**
   * The day interest starts.
   * Use it when: Always. Take the day the money went out if the agreement counts interest from there, not the day it was signed.
   * Guide: 03-dates
   */
  startDate: string;
  /**
   * The day you look at the loan. Payments, fees and changes with a later `effectiveDate` are left out. Those of that same day count.
   * Use it when: Always. For a payoff letter it is the payoff day. For the whole history of a closed loan, a day after the last payment.
   * Guide: 03-dates
   */
  snapshotDate: string;
  /**
   * Builds the report as you would have seen it on that day. Everything with a later `enteredDate` is left out.
   * Use it when: You want to repeat an old statement or letter, before a correction came in.
   * Left out: Everything counts, whenever it was entered
   * Guide: 03-dates
   */
  asKnownOnDate?: string;
  /** The amount the borrower owes on the first day, with any fee that was added to the loan. Guide: 06-rates-payments-terms */
  principalCents: number;
  /**
   * The rate a year in hundredths of a percent (basis points): `1200` is 12%.
   * Use it when: Your system stores whole basis points.
   * Left out: Required when `annualRatePct` is missing too (refused otherwise)
   * Guide: 06-rates-payments-terms
   */
  annualRateBps?: number;
  /**
   * The interest rate in percent: `11.375`. Up to four decimals.
   * Use it when: Always, or `annualRateBps`. It wins when both are there.
   * Left out: `annualRateBps` counts
   * Guide: 06-rates-payments-terms
   */
  annualRatePct?: number;
  /** Number of scheduled payment periods (months for MONTHLY; payment count for SEMI_MONTHLY, BI_WEEKLY, and WEEKLY). */
  termMonths: number;
  /**
   * Adds this many payments at the end. With `contractPaymentCents` the payment stays the same, so the new bills are $0 unless something is left to pay.
   * Use it when: A longer term without a date or a record. Otherwise use a `TERM` change (page 9).
   * Left out: 0
   * Guide: 06-rates-payments-terms
   */
  termExtensionMonths?: number;
  /**
   * A fee that was kept back from the money paid out. It counts as a prepaid finance charge: APR and finance charge go up, balance and bills do not change.
   * Use it when: The borrower received less than `principalCents`.
   * Left out: 0
   * Guide: 06-rates-payments-terms
   */
  originationFeeCents?: number;
  /** Unearned origination fee rebate method applied on early payoff (`'NONE'` default). */
  originationFeeRebateMethod?: OriginationFeeRebateMethod;
  /**
   * The regular payment printed in the agreement.
   * Use it when: Always, when you have an agreement. The library would calculate it from the real days and may be some cents off.
   * Left out: The library calculates a level payment
   * Guide: 06-rates-payments-terms
   */
  contractPaymentCents?: number | null;
  /** Picks one of the three models above. Guide: 04-billing-models */
  billingModel: BillingModel;
  /** `MONTHLY_ON_BALANCE` only (#178): when regular payments leave the interest-bearing balance (`'RECEIVED'` default, or `'DUE_DATE'`). */
  regularPaymentsCountFrom?: RegularPaymentCountRule;
  /** Which bill, and which part of it, gets the money first. Guide: 07-payments */
  allocationStrategy: AllocationStrategy;
  /**
   * Which days are counted, and into how many days the year is divided.
   * Use it when: Always. The agreement names it, often as "365-day year", "360-day year" or "twelve 30-day months".
   * Guide: 05-day-counts-and-rounding
   */
  convention: DayCountConvention;
  /** How a fraction of a cent of interest becomes whole cents. Guide: 05-day-counts-and-rounding */
  roundingMode: RoundingMode;
  /** Priority order for `CUSTOM_ORDER`; each entry must be `'FEES' | 'INTEREST' | 'PRINCIPAL'` (unknown or duplicate buckets fail closed). */
  customWaterfall?: Array<'FEES' | 'INTEREST' | 'PRINCIPAL'>;
  /** Defaults to `'PER_BILL'` for `AMORTIZED` and `'ALL_DUE_BILLS'` for `DAILY_SIMPLE_INTEREST` / `MONTHLY_ON_BALANCE`. Passing `'PER_BILL'` on `DAILY_SIMPLE_INTEREST` or `MONTHLY_ON_BALANCE` fails closed (#211). */
  waterfallScope?: WaterfallScope;
  /**
   * When a payment that comes before its due date is booked.
   * Use it when: Your system holds an early payment and posts it on the due date.
   * Left out: `'ON_RECEIPT'`
   * Guide: 07-payments
   */
  earlyInstallments?: EarlyInstallmentRule;
  /**
   * `true`: a bill is only paid when its fees are paid too, so a payment of the regular amount can leave a bill open by the fee.
   * Use it when: The agreement and the law of the loan allow it. For US consumer loans the default is the safe one (see "A late fee must not make the next payment late").
   * Left out: `false`
   * Guide: 10-fees
   */
  feesCountTowardDelinquency?: boolean;
  /**
   * Drops a rest of this much or less, but only on or after the due date of the last bill. The amount is in `summary.writtenOffSmallBalanceCents`.
   * Use it when: "We don't collect less than $5." Before the last due date, use a `FORGIVE` change instead.
   * Left out: 0: every cent stays owed
   * Guide: 11-payoff
   */
  smallBalanceCents?: number;
  /** Optional delinquency tolerance threshold in cents: past-due bills with `remainingDueCents <= delinquencyThresholdCents` do not accrue `daysPastDue`, do not mark the loan past due, and do not trigger `lateFeeRule` fees (default `0`, off). Unpaid cents are never forgiven and remain in `remainingDueCents` and `payoffQuoteCents`. */
  delinquencyThresholdCents?: number;
  /** Optional delinquency satisfaction rule in basis points (`1..=10000`, e.g., `9000` = 90% paid satisfies the bill for DPD/late fees per 65 FR 36903, Rule `L-1`). Mutually exclusive with non-zero `delinquencyThresholdCents`. */
  delinquencyThresholdPctBps?: number;
  /**
   * A new rate from a date on. The payment is calculated again.
   * Use it when: The rate steps up or down as signed, or follows an index.
   * Left out: The rate stays
   * Guide: 06-rates-payments-terms
   */
  rateOverrides?: ServicingRateOverride[];
  /** Optional per-period payment overrides. `period` is 1-based; when `opening` is present, `period: 1` targets the first future bill (`nextDueDate`), matching `dueDateOverrides` (#298.13). Emits `UNUSED_PAYMENT_OVERRIDE` if a period matches no bill. */
  paymentOverrides?: ServicingPaymentOverride[];
  /**
   * Amounts that raise or lower the principal on a day.
   * Use it when: More money was paid out to the borrower, or a wrong balance is corrected. For principal that is given up, use `FORGIVE`: it is counted as forgiven. For money from the borrower, use `deposits`.
   * Left out: None
   * Guide: 09-changes
   */
  balanceModifications?: ServicingBalanceMod[];
  /**
   * Fees that belong to a bill, by its number.
   * Use it when: The agreement has a fee in the schedule.
   * Left out: None
   * Guide: 10-fees
   */
  perTermFees?: ServicingFeeItem[];
  /**
   * Fees with a date. They stand next to the bills, not on them.
   * Use it when: Your system charged a fee on a day.
   * Left out: None
   * Guide: 10-fees
   */
  fees?: ServicingDatedFee[];
  /**
   * Adds or takes off interest on a day. No bill changes: the amount shows in the payoff and is settled by the next payments.
   * Use it when: Your system booked a correction, a goodwill credit or interest that was missed. To forgive interest that is owed, use `FORGIVE` (page 9).
   * Left out: None
   * Guide: 07-payments
   */
  interestAdjustments?: ServicingInterestAdjustment[];
  /**
   * `true` puts the part of a credit that is larger than the interest owed on principal, on the same day.
   * Use it when: The agreement or the settlement says that a credit lowers the balance.
   * Left out: `false`: the rest waits and pays later interest
   * Guide: 07-payments
   */
  interestAdjustmentCreditToPrincipal?: boolean;
  /**
   * What was agreed after signing, one entry for each agreement.
   * Use it when: Something was agreed after signing.
   * Left out: No changes
   * Guide: 09-changes
   */
  changes?: ServicingChange[];
  /**
   * The state of the loan at the end of one day (`asOf`). The library goes on from there and makes no bills before that day, only the unpaid ones you list.
   * Use it when: You take over a loan in the middle.
   * Left out: The loan starts new on `startDate`
   * Guide: 12-hand-over
   */
  opening?: ServicingOpeningState;
  /**
   * The list of payments.
   * Use it when: The borrower has paid something.
   * Left out: No payment was made
   * Guide: 07-payments
   */
  deposits?: ServicingDeposit[];
  /**
   * How often a payment is due.
   * Use it when: Payments are not monthly.
   * Left out: `'MONTHLY'`
   * Guide: 06-rates-payments-terms
   */
  paymentFrequency?: PaymentFrequency;
  /**
   * The first so many bills are interest only. `termMonths` includes them.
   * Use it when: "Interest only for the first 6 months"
   * Left out: 0
   * Guide: 06-rates-payments-terms
   */
  interestOnlyPeriods?: number;
  /**
   * The part of the principal that is planned for the last bill. Every calculated payment leaves it there.
   * Use it when: The agreement has a large last payment. Give it even if `contractPaymentCents` is given: a later change calculates the payment again and needs it.
   * Left out: Nothing is planned for the last bill
   * Guide: 06-rates-payments-terms
   */
  balloonPaymentCents?: number | null;
  /**
   * The rate never goes below, or above, this. A signed rate or a change that goes past it is held there with `RATE_CLAMPED_TO_FLOOR` or `RATE_CLAMPED_TO_CAP`.
   * Use it when: The agreement names a lowest or highest rate.
   * Left out: No limit
   * Guide: 06-rates-payments-terms
   */
  rateFloorBps?: number | null;
  /**
   * The rate never goes below, or above, this. A signed rate or a change that goes past it is held there with `RATE_CLAMPED_TO_FLOOR` or `RATE_CLAMPED_TO_CAP`.
   * Use it when: The agreement names a lowest or highest rate.
   * Left out: No limit
   * Guide: 06-rates-payments-terms
   */
  rateCapBps?: number | null;
  /**
   * Numbers of the bills on which nothing is due, starting at 1. Interest goes on, the number of payments stays, and the last bill takes the difference. A number that matches no bill is ignored without a warning.
   * Use it when: A month without a payment that was planned from the start. For one that was agreed later use a `SKIP` change (page 9): it also says what happens to the interest and can add a month. It is not part of the disclosure. For that, give the bill a `paymentOverrides` entry of 0 with `plannedAtOrigination: true`.
   * Left out: None
   * Guide: 06-rates-payments-terms
   */
  skippedPeriods?: number[];
  /** Optional per-period due-date overrides. `period` is 1-based; when `opening` is present, `period: 1` targets the first future bill (`nextDueDate`). Emits `UNUSED_DUE_DATE_OVERRIDE` if a period matches no bill. */
  dueDateOverrides?: ServicingDueDateOverride[];
  /**
   * `true` puts all money above the bills due on principal (when nothing is due yet, an early payment still pays the next bill first). The next bill stays due in full and the loan ends earlier.
   * Use it when: The agreement says that a prepayment does not delay the next payment.
   * Left out: `false`: the money pays the next bills ahead
   * Guide: 07-payments
   */
  convertExcessToPrincipal?: boolean;
  /**
   * A bill counts as open this many days before it is due. It changes `bills[].openDate`, the status `OPEN` and the open-bill counts, and no amounts.
   * Use it when: Your system sends the bill ahead, for example 21 days before.
   * Left out: 0: a bill opens on its due date
   * Guide: 03-dates
   */
  preBillDays?: number;
  /**
   * A payment that arrives up to this many days before a due date pays that bill, with its full month of interest. A payment that arrives earlier than that lowers the balance for the running month. 0 to 365. Monthly model only.
   * Use it when: Your system draws this line somewhere else, or not at all (0).
   * Left out: 15 days for monthly bills, 7 for twice a month and every two weeks, 3 for weekly
   * Guide: 04-billing-models
   */
  earlyPaymentWindowDays?: number;
  /**
   * What happens when a month is not a plain month: extra principal in the middle, or a first period of odd length. One word for both, or an object to set them apart. Monthly model only.
   * Use it when: Extra principal has to count from the day it arrives, or a long first period has to be charged by its days.
   * Left out: `'WHOLE'`
   * Guide: 04-billing-models
   */
  partialMonths?: PartialMonthRule;
  /**
   * When a month was paid ahead and the loan is paid off before that due date, `true` gives back the interest for the days not used. `'SAME_DAY'` gives back only what a payment on the payoff day itself was charged ahead (so splitting a payoff on one day costs the same as one payment). Monthly model only.
   * Use it when: The agreement charges interest only up to the payoff day (`true`), or you want same-day split payoffs to match one payment (`'SAME_DAY'`).
   * Left out: `false`: the month stays charged in full
   * Guide: 04-billing-models
   */
  creditUnusedDaysOnPayoff?: boolean | 'SAME_DAY';
  /** For `DAILY_SIMPLE_INTEREST` (#62): round at each payment (`PER_PAYMENT`, default) or accumulate exact interest within each real billing period (`WITHIN_BILLING_PERIOD`). */
  interestRoundingRule?: DsiInterestRoundingRule;
  /** Optional first scheduled bill due date (`YYYY-MM-DD`, #91). */
  firstDueDate?: string;
  /** Optional monthly due day (`1..=31`, #91). */
  dueDay?: number;
  /** Optional two due days `[day1, day2]` for `SEMI_MONTHLY` loans (`31` means month-end, #91). */
  dueDays?: [number, number];
  /** When true, recalculates the post-interest-only regular payment from the actual principal owed at the end of the IO period (#97). */
  recalculateAfterInterestOnly?: boolean;
  /** Optional contract late-fee rule for automatic late-fee determination and/or charging (#92). */
  lateFeeRule?: ServicingLateFeeRule;
  /** Optional amounts the servicing system asked the borrower for, checked into `report.amountsAsked` (#154). */
  amountsAsked?: ServicingAmountAsked[];
  /** Optional subset of report sections to compute & return (#90). */
  include?: ServicingReportSection[];
  /** When true, runs runtime invariant certification over the full unfiltered report and attaches `report.certificate`. */
  certify?: boolean;
}

export interface TilaPaymentRow {
  /** Of one payment: its number, day, amount, split, and the balance after it. Guide: 13-report */
  paymentNumber: number;
  /** Of one payment: its number, day, amount, split, and the balance after it. Guide: 13-report */
  paymentDate: string;
  /** Of one payment: its number, day, amount, split, and the balance after it. Guide: 13-report */
  paymentAmountCents: number;
  /** Of one payment: its number, day, amount, split, and the balance after it. Guide: 13-report */
  principalCents: number;
  /** Of one payment: its number, day, amount, split, and the balance after it. Guide: 13-report */
  interestCents: number;
  /** Of one payment: its number, day, amount, split, and the balance after it. Guide: 13-report */
  feesCents: number;
  /** Of one payment: its number, day, amount, split, and the balance after it. Guide: 13-report */
  balanceCents: number;
}

export interface TilaDisclosure {
  /** The APR by Appendix J of Regulation Z. Guide: 13-report */
  annualPercentageRatePct: number;
  /** The APR by Appendix J of Regulation Z. Guide: 13-report */
  annualPercentageRateBps: number;
  /** All costs of the credit, and the part paid at the start (`originationFeeCents`). Guide: 13-report */
  financeChargeCents: number;
  /** The loan amount without the prepaid part, and the sum of all payments. Guide: 13-report */
  amountFinancedCents: number;
  /** The loan amount without the prepaid part, and the sum of all payments. Guide: 13-report */
  totalOfPaymentsCents: number;
  /** All costs of the credit, and the part paid at the start (`originationFeeCents`). Guide: 13-report */
  prepaidFinanceChargeCents: number;
  /** How many payments, and each of them. Guide: 13-report */
  paymentCount: number;
  /** How many payments, and each of them. Guide: 13-report */
  paymentSchedule: TilaPaymentRow[];
  /** The disclosure as plain text. It is not a finished disclosure: have the final form checked by your lawyers. Guide: 13-report */
  formattedDocument: string;
}

export interface BillPaymentSlice {
  /** Of one such payment: which one, its day, and its split on this bill. Guide: 13-report */
  depositId: string;
  /** Of one such payment: which one, its day, and its split on this bill. Guide: 13-report */
  effectiveDate: string;
  /** Of one such payment: which one, its day, and its split on this bill. Guide: 13-report */
  allocatedFeesCents: number;
  /** Of one such payment: which one, its day, and its split on this bill. Guide: 13-report */
  allocatedInterestCents: number;
  /** Of one such payment: which one, its day, and its split on this bill. Guide: 13-report */
  allocatedPrincipalCents: number;
  /** Of one such payment: which one, its day, and its split on this bill. Guide: 13-report */
  totalCents: number;
}

export interface ServicingBill {
  /** The number of the bill, the first day of its billing period, the day the bill is written (`preBillDays` before the due date), and the due date. Guide: 13-report */
  billNo: number;
  /** The number of the bill, the first day of its billing period, the day the bill is written (`preBillDays` before the due date), and the due date. Guide: 13-report */
  periodStart: string;
  /** The number of the bill, the first day of its billing period, the day the bill is written (`preBillDays` before the due date), and the due date. Guide: 13-report */
  openDate: string;
  /** The number of the bill, the first day of its billing period, the day the bill is written (`preBillDays` before the due date), and the due date. Guide: 13-report */
  dueDate: string;
  /** The rate of this bill. `annualRateBps` is rounded. Guide: 13-report */
  annualRateBps: number;
  /** The rate of this bill. `annualRateBps` is rounded. Guide: 13-report */
  annualRatePct?: number;
  /**
   * The balance by the schedule before and after the bill, and a change of the balance inside its period. For the balance that is really owed use `summary.remainingPrincipalCents`.
   * Guide: 13-report
   */
  openingBalanceCents: number;
  /**
   * The balance by the schedule before and after the bill, and a change of the balance inside its period. For the balance that is really owed use `summary.remainingPrincipalCents`.
   * Guide: 13-report
   */
  balanceModCents: number;
  /** What the bill asks for, and the plan for its split. Guide: 13-report */
  scheduledInterestCents: number;
  /** What the bill asks for, and the plan for its split. Guide: 13-report */
  scheduledFeesCents: number;
  /** What the bill asks for, and the plan for its split. Guide: 13-report */
  scheduledPrincipalCents: number;
  /** What the bill asks for, and the plan for its split. Guide: 13-report */
  totalDueCents: number;
  /** What is missing, and what was paid. Guide: 13-report */
  paidInterestCents: number;
  /** What is missing, and what was paid. Guide: 13-report */
  paidFeesCents: number;
  /** What is missing, and what was paid. Guide: 13-report */
  paidPrincipalCents: number;
  /** What is missing, and what was paid. Guide: 13-report */
  totalPaidCents: number;
  /** What is missing, and what was paid. Guide: 13-report */
  remainingDueCents: number;
  /**
   * The balance by the schedule before and after the bill, and a change of the balance inside its period. For the balance that is really owed use `summary.remainingPrincipalCents`.
   * Guide: 13-report
   */
  closingBalanceCents: number;
  /**
   * `PAID`; `PARTIAL`: part of it is paid; `PAST_DUE`: nothing is paid and the due date has passed; `OPEN`: written, not yet late; `UPCOMING`: not written yet.
   * Guide: 13-report
   */
  status: 'PAID' | 'PARTIAL' | 'PAST_DUE' | 'OPEN' | 'UPCOMING';
  /** Days since its due date, while something is missing. A `PARTIAL` bill can be late too. Guide: 13-report */
  daysPastDue: number;
  /** The payments that went into this bill; `true` when there is more than one. Guide: 13-report */
  splitPayment: boolean;
  /** The payments that went into this bill; `true` when there is more than one. Guide: 13-report */
  payments: BillPaymentSlice[];
  /** The changes that moved this bill or its amount. Guide: 13-report */
  changeIds: string[];
  /** Part of `totalPaidCents` that paid a late fee instead under `16 CFR § 444.4` (#154). */
  lateFeeCreditCents: number;
}

export interface ServicingFeeRecord {
  /** The fee as you gave it. Guide: 13-report */
  id: string;
  /** The fee as you gave it. Guide: 13-report */
  effectiveDate: string;
  /** The fee as you gave it. Guide: 13-report */
  amountCents: number;
  /** The fee as you gave it. Guide: 13-report */
  kind: DatedFeeKind;
  /** The fee as you gave it. Guide: 13-report */
  waivedDate?: string;
  /** What was paid on it, by which payments, and what is missing. Guide: 13-report */
  paidCents: number;
  /** What was paid on it, by which payments, and what is missing. Guide: 13-report */
  remainingUnpaidCents: number;
  /** What was paid on it, by which payments, and what is missing. Guide: 13-report */
  paidByDepositIds: string[];
}

export interface DepositBillAllocation {
  /** Of one such bill: which one, how much it got, and what is missing on it afterwards. Guide: 13-report */
  billNo: number;
  /** Of one such bill: which one, how much it got, and what is missing on it afterwards. Guide: 13-report */
  dueDate: string;
  /** How it was split. Guide: 13-report */
  allocatedFeesCents: number;
  /** How it was split. Guide: 13-report */
  allocatedInterestCents: number;
  /** How it was split. Guide: 13-report */
  allocatedPrincipalCents: number;
  /** Of one such bill: which one, how much it got, and what is missing on it afterwards. Guide: 13-report */
  totalCents: number;
  /** Of one such bill: which one, how much it got, and what is missing on it afterwards. Guide: 13-report */
  billRemainingAfterCents: number;
}

export interface DepositAllocationTrace {
  /** What you put in. Guide: 13-report */
  depositId: string;
  /** What you put in. Guide: 13-report */
  effectiveDate: string;
  /** What you put in. Guide: 13-report */
  channel: string;
  /** What you put in. Guide: 13-report */
  note: string;
  /** The payment, what was sent back, and what counted. Guide: 13-report */
  grossAmountCents: number;
  /** The payment, what was sent back, and what counted. Guide: 13-report */
  refundedCents: number;
  /** The payment, what was sent back, and what counted. Guide: 13-report */
  netAppliedCents: number;
  /** The part that went to principal and to no bill. It is also in `allocatedPrincipalCents`. Guide: 13-report */
  excessToPrincipalCents: number;
  /** What was left after everything was paid. Guide: 13-report */
  unallocatedExcessCents: number;
  /** How it was split. Guide: 13-report */
  allocatedFeesCents: number;
  /** How it was split. Guide: 13-report */
  allocatedInterestCents: number;
  /** How it was split. Guide: 13-report */
  allocatedPrincipalCents: number;
  /** The principal before and after it. Guide: 13-report */
  loanPrincipalBeforeCents: number;
  /** The principal before and after it. Guide: 13-report */
  loanPrincipalAfterCents: number;
  /** The bills it paid. Guide: 13-report */
  billsTouched: number[];
  /** The bills it paid. Guide: 13-report */
  billAllocations: DepositBillAllocation[];
  /** What you put in. Guide: 13-report */
  refunds: ServicingRefund[];
  /** `false` when it was returned or switched off. Guide: 13-report */
  active: boolean;
  /**
   * `false`: this payment has no effect in this report yet, or not any more. It is later than `snapshotDate`, held (see `heldUntilDueDate`), returned, or not `active`. A payment that was not yet known on `asKnownOnDate` has no line at all.
   * Guide: 13-report
   */
  appliedAsOfSnapshot: boolean;
  /** The due date for which the payment is held (`earlyInstallments: 'ON_DUE_DATE'`, page 7). Guide: 13-report */
  heldUntilDueDate?: string;
}

export interface ServicingHighlights {
  /** What the loan ran with. `paymentFrequency` can differ from the input after a `FREQUENCY` change. Guide: 13-report */
  billingModel: BillingModel;
  /** What the loan ran with. `paymentFrequency` can differ from the input after a `FREQUENCY` change. Guide: 13-report */
  allocationStrategy: AllocationStrategy;
  /** The loan is closed, and since when. Guide: 13-report */
  isPaidInFull: boolean;
  /** The loan is closed, and since when. Guide: 13-report */
  paidOffDate?: string;
  /** Days since the due date of the oldest bill that is not paid. 0 on the due date itself. Guide: 13-report */
  isPastDue: boolean;
  /** Days since the due date of the oldest bill that is not paid. 0 on the due date itself. Guide: 13-report */
  daysPastDue: number;
  /** Bills that are open and not fully paid, past due ones included. Guide: 13-report */
  hasOpenBills: boolean;
  /** Bills that are open and not fully paid, past due ones included. Guide: 13-report */
  openBillCount: number;
  /** Money that is left after the payoff. It belongs to the borrower. Guide: 13-report */
  hasOverpayment: boolean;
  /** Money that is left after the payoff. It belongs to the borrower. Guide: 13-report */
  overpaymentCents: number;
  /** `true` when the input has this kind of thing. Use them to sort loans, not to calculate. Guide: 13-report */
  hasRateOverrides: boolean;
  /** `true` when the input has this kind of thing. Use them to sort loans, not to calculate. Guide: 13-report */
  hasPaymentOverrides: boolean;
  /** `true` when the input has this kind of thing. Use them to sort loans, not to calculate. Guide: 13-report */
  hasBalanceModifications: boolean;
  /** `true` when the input has this kind of thing. Use them to sort loans, not to calculate. Guide: 13-report */
  hasTermExtension: boolean;
  /** `true` when the input has this kind of thing. Use them to sort loans, not to calculate. Guide: 13-report */
  hasFees: boolean;
  /** `true` when the input has this kind of thing. Use them to sort loans, not to calculate. Guide: 13-report */
  hasRefunds: boolean;
  /** What the loan ran with. `paymentFrequency` can differ from the input after a `FREQUENCY` change. Guide: 13-report */
  paymentFrequency: PaymentFrequency;
  /** `true` when the input has this kind of thing. Use them to sort loans, not to calculate. Guide: 13-report */
  hasInterestOnly: boolean;
  /** `true` when the input has this kind of thing. Use them to sort loans, not to calculate. Guide: 13-report */
  hasBalloon: boolean;
  /** `true` when the input has this kind of thing. Use them to sort loans, not to calculate. Guide: 13-report */
  hasSkippedPeriods: boolean;
  /** `true` when the input has this kind of thing. Use them to sort loans, not to calculate. Guide: 13-report */
  hasDueDateOverrides: boolean;
  /** `true` when the input has this kind of thing. Use them to sort loans, not to calculate. Guide: 13-report */
  hasPreBillDays: boolean;
  /** Interest is stopped on `snapshotDate` (page 9). Guide: 13-report */
  accrualSuspended: boolean;
  /** A `CANCEL` change has undone the loan (page 9). Guide: 13-report */
  isCanceled: boolean;
  /** Payoff balance owed when open, non-canceled, and strictly past the last non-zero due date (`0` otherwise, #241). */
  maturedBalanceCents: number;
}

export interface ServicingSummary {
  /** The payment that was signed, and the one in force now. Guide: 13-report */
  regularPaymentCents: number;
  /** Principal that is owed, without money that was set aside. Guide: 13-report */
  remainingPrincipalCents: number;
  /**
   * Interest on all bills, past and future. Active fees charged so far, already-paid portions of waived fees, and fees on later bills; an unpaid waived fee is excluded.
   * Guide: 13-report
   */
  totalScheduledInterestCents: number;
  /**
   * Interest on all bills, past and future. Active fees charged so far, already-paid portions of waived fees, and fees on later bills; an unpaid waived fee is excluded.
   * Guide: 13-report
   */
  totalScheduledFeesCents: number;
  /** Money received up to `snapshotDate`, less returns and refunds, and how it was split. Guide: 13-report */
  totalPaidCents: number;
  /** Money received up to `snapshotDate`, less returns and refunds, and how it was split. Guide: 13-report */
  totalPaidPrincipalCents: number;
  /** Money received up to `snapshotDate`, less returns and refunds, and how it was split. Guide: 13-report */
  totalPaidInterestCents: number;
  /** Money received up to `snapshotDate`, less returns and refunds, and how it was split. Guide: 13-report */
  totalPaidFeesCents: number;
  /** Fees that are owed, and amounts that wait until the last bill. Guide: 13-report */
  unpaidFeesCents: number;
  /** What was forgiven, dropped at the end (`smallBalanceCents`), and corrected. Guide: 13-report */
  totalInterestAdjustmentsCents: number;
  /** Money sent back, money left over, and money held for a later due date. Guide: 13-report */
  totalRefundedCents: number;
  /** What was forgiven, dropped at the end (`smallBalanceCents`), and corrected. Guide: 13-report */
  totalForgivenCents: number;
  /** What was forgiven, dropped at the end (`smallBalanceCents`), and corrected. Guide: 13-report */
  writtenOffSmallBalanceCents: number;
  /** What is missing on all bills whose due date has passed. Guide: 13-report */
  totalPastDueCents: number;
  /** Money sent back, money left over, and money held for a later due date. Guide: 13-report */
  unallocatedOverpaymentCents: number;
  /** Closes the loan on `snapshotDate`. Page 11 has the parts it is made of. Guide: 13-report */
  payoffQuoteCents: number;
  /** Interest that is owed up to `snapshotDate`, the day itself not counted. Guide: 13-report */
  accruedInterestToSnapshotCents: number;
  /** Interest of one day in millionths of a cent. Guide: 13-report */
  perDiemMicroCents: number;
  /** How many bills are paid and how many there are, and the highest number among the paid ones. A skipped bill of $0 is not counted as paid. Guide: 13-report */
  lastSatisfiedBillNo: number | null;
  /** The first bill from `snapshotDate` on that is not fully paid. `null` after the last one. Guide: 13-report */
  nextUpcomingDueDate: string | null;
  /** How many bills are paid and how many there are, and the highest number among the paid ones. A skipped bill of $0 is not counted as paid. Guide: 13-report */
  billsPaid: number;
  /** How many bills are paid and how many there are, and the highest number among the paid ones. A skipped bill of $0 is not counted as paid. Guide: 13-report */
  billsTotal: number;
  /**
   * When the loan ends if each bill from now on is paid on time, the last payment, and how many are left. What is missing now is added to the last payment.
   * Guide: 13-report
   */
  projectedPayoffDate?: string | null;
  /**
   * When the loan ends if each bill from now on is paid on time, the last payment, and how many are left. What is missing now is added to the last payment.
   * Guide: 13-report
   */
  projectedFinalPaymentCents?: number | null;
  /**
   * When the loan ends if each bill from now on is paid on time, the last payment, and how many are left. What is missing now is added to the last payment.
   * Guide: 13-report
   */
  projectedRemainingPayments: number;
  /** Unused interest credit applied against payoff (MOB early-payoff unused days, or excess unapplied interest credit from negative `interestAdjustments`/`FORGIVE`/opening across all 3 models, #74, #150). */
  unusedInterestCreditCents: number;
  /** Total early installment cash held unapplied until its due date under `earlyInstallments: 'ON_DUE_DATE'`. */
  heldEarlyPaymentsCents: number;
  /** Active regular payment currently in force on `snapshotDate` (#83). */
  currentPaymentCents: number;
  /** Unearned future scheduled interest paid early on an `AMORTIZED` loan (#80). */
  unearnedInterestPaidCents: number;
  /** Non-interest-bearing balance set aside via `SET_ASIDE` or `MODIFY` (#96). */
  setAsideCents: number;
  /** Unearned origination fee rebate credited on early payoff (when `originationFeeRebateMethod` is not `'NONE'`). */
  originationFeeRebateCents: number;
  /** Late-fee money that was also counted toward bills under `16 CFR § 444.4` (equals `sum(bills[].lateFeeCreditCents)`, #154). */
  lateFeeCreditCents: number;
  /** Principal balance that daily payoff interest accrues on as of `snapshotDate` (#238). */
  payoffAccrualPrincipalCents: number;
  /** Canonical maturity date: the term's last scheduled due date (`bill_dates.last()`, ISO `YYYY-MM-DD`, #245, ADR 0016). */
  maturityDate?: string | null;
}

/**
 * Note: When `input.include` (or `options.include` on `evaluateServicingPortfolio`) is specified,
 * unrequested top-level section keys are omitted from the serialized JSON at runtime rather than
 * filled with zeroed placeholder objects. Properties remain required on this type for strict
 * backward compatibility with full-report callers.
 */
export interface ServicingEvaluationReport {
  /** The version that worked it out. Store it with the numbers. Guide: 13-report */
  coreVersion: string;
  /** What you put in. Guide: 13-report */
  loanId: string;
  /** What you put in. Guide: 13-report */
  loanName: string;
  /** What you put in. Guide: 13-report */
  snapshotDate: string;
  /** The sections of the report. `include` picks them; `amountsAsked` is only there when the input has it. Guide: 13-report */
  highlights: ServicingHighlights;
  /** The sections of the report. `include` picks them; `amountsAsked` is only there when the input has it. Guide: 13-report */
  summary: ServicingSummary;
  /** The sections of the report. `include` picks them; `amountsAsked` is only there when the input has it. Guide: 13-report */
  tila: TilaDisclosure;
  /** The sections of the report. `include` picks them; `amountsAsked` is only there when the input has it. Guide: 13-report */
  bills: ServicingBill[];
  /** The sections of the report. `include` picks them; `amountsAsked` is only there when the input has it. Guide: 13-report */
  depositTraces: DepositAllocationTrace[];
  /** The sections of the report. `include` picks them; `amountsAsked` is only there when the input has it. Guide: 13-report */
  feeLedger: ServicingFeeRecord[];
  /** The sections of the report. `include` picks them; `amountsAsked` is only there when the input has it. Guide: 13-report */
  interestAdjustments: ServicingInterestAdjustmentRecord[];
  /** The sections of the report. `include` picks them; `amountsAsked` is only there when the input has it. Guide: 13-report */
  accrualLines: AccrualStretchLine[];
  /** The sections of the report. `include` picks them; `amountsAsked` is only there when the input has it. Guide: 13-report */
  closingSnapshot: ServicingOpeningState;
  /** The sections of the report. `include` picks them; `amountsAsked` is only there when the input has it. Guide: 13-report */
  markdownExplanation: string;
  /** The sections of the report. `include` picks them; `amountsAsked` is only there when the input has it. Guide: 13-report */
  warnings: ServicingWarning[];
  /** The sections of the report. `include` picks them; `amountsAsked` is only there when the input has it. Guide: 13-report */
  lateFees: ServicingLateFeeCheck[];
  /** The sections of the report. `include` picks them; `amountsAsked` is only there when the input has it. Guide: 13-report */
  modifications: ServicingModificationRecord[];
  /** Checked `amountsAsked` rows when supplied or explicitly requested via `include: ['AMOUNTS_ASKED']` (#154). */
  amountsAsked?: ServicingAmountAskedCheck[];
  /** Runtime invariant certificate attached when `input.certify` (or batch `options.certify`) is `true`. */
  certificate?: ProofCertificateV1;
}

export interface PayoffScheduleDay {
  /** The day, and the amount that closes the loan on it. This is the number for the letter. Guide: 11-payoff */
  date: string;
  /** The three main parts. With money set aside, a credit or a fee rebate they don't add up to the payoff: see the table at the top. Guide: 11-payoff */
  remainingPrincipalCents: number;
  /** The three main parts. With money set aside, a credit or a fee rebate they don't add up to the payoff: see the table at the top. Guide: 11-payoff */
  accruedInterestCents: number;
  /** The three main parts. With money set aside, a credit or a fee rebate they don't add up to the payoff: see the table at the top. Guide: 11-payoff */
  unpaidFeesCents: number;
  /** The day, and the amount that closes the loan on it. This is the number for the letter. Guide: 11-payoff */
  payoffQuoteCents: number;
}

export interface PayoffScheduleReport {
  /** For your records. Guide: 11-payoff */
  coreVersion: string;
  /** For your records. Guide: 11-payoff */
  loanId: string;
  /** For your records. Guide: 11-payoff */
  fromDate: string;
  /** For your records. Guide: 11-payoff */
  throughDate: string;
  /** One line for each day. Guide: 11-payoff */
  days: PayoffScheduleDay[];
}

export type ServicingPortfolioItem =
  | {
      /** `'OK'` or `'ERROR'`. Guide: 15-portfolios */
      status: 'OK';
      /** The `id` of the loan, or its place in the list (`loans[2]`) when it has none. Guide: 15-portfolios */
      loanId: string;
      /** With `'OK'`: the same report as from `evaluateServicingLoan`. Guide: 15-portfolios */
      report: ServicingEvaluationReport;
    }
  | {
      /** `'OK'` or `'ERROR'`. Guide: 15-portfolios */
      status: 'ERROR';
      /** The `id` of the loan, or its place in the list (`loans[2]`) when it has none. Guide: 15-portfolios */
      loanId: string;
      /** With `'ERROR'`: what is wrong with the input, in words. Guide: 15-portfolios */
      error: string;
    };

export interface ServicingPortfolioTotals {
  /** Sums over the loans that were calculated, and how many these are: Guide: 15-portfolios */
  loanCount: number;
  /** What is owed, by part. Guide: 15-portfolios */
  remainingPrincipalCents: number;
  /** What is owed, by part. Guide: 15-portfolios */
  setAsideCents: number;
  /** What is owed, by part. Guide: 15-portfolios */
  accruedInterestCents: number;
  /** What is owed, by part. Guide: 15-portfolios */
  unpaidFeesCents: number;
  /** What is late, and what would close all loans. Guide: 15-portfolios */
  totalPastDueCents: number;
  /** What is late, and what would close all loans. Guide: 15-portfolios */
  payoffQuoteCents: number;
}

export interface ServicingPortfolioOptions {
  /**
   * The sections every report gets (page 13). A loan with its own `include` keeps that.
   * Use it when: Nearly always with many loans: a short report is much smaller and faster to pass on.
   * Left out: All sections
   * Guide: 15-portfolios
   */
  include?: ServicingReportSection[];
  /** When true, certifies every succeeded loan and attaches `report.certificate`. */
  certify?: boolean;
}

export interface ServicingPortfolioReport {
  /** The version of the library. Store it with the result. Guide: 15-portfolios */
  coreVersion: string;
  /** How many came in, how many were calculated, how many were refused. Guide: 15-portfolios */
  totalLoans: number;
  /** How many came in, how many were calculated, how many were refused. Guide: 15-portfolios */
  succeeded: number;
  /** How many came in, how many were calculated, how many were refused. Guide: 15-portfolios */
  failed: number;
  /** Sums over the loans that were calculated, and how many these are: Guide: 15-portfolios */
  totals: ServicingPortfolioTotals;
  /** One line per loan, in the order you gave them. Guide: 15-portfolios */
  items: ServicingPortfolioItem[];
}

export interface FormalInvariantCheck {
  /** The name of the check, its rule as a formula, and the result. Guide: 14-verify */
  id: string;
  /** The name of the check, its rule as a formula, and the result. Guide: 14-verify */
  law: string;
  /** The name of the check, its rule as a formula, and the result. Guide: 14-verify */
  passed: boolean;
  /** The numbers of this loan in a sentence, and which program checked it. Guide: 14-verify */
  verifier: string;
  /** The numbers of this loan in a sentence, and which program checked it. Guide: 14-verify */
  detail: string;
}

export interface ProofEngineCapability {
  /** Name, tier, platform target, and scope of the verifier. Guide: 14-verify */
  engine: string;
  /** Name, tier, platform target, and scope of the verifier. Guide: 14-verify */
  tier: string;
  /** `'ACTIVE'` for the pure-Rust runtime invariant verifier executed inside this call. Guide: 14-verify */
  status: string;
  /** Name, tier, platform target, and scope of the verifier. Guide: 14-verify */
  target: string;
  /** Name, tier, platform target, and scope of the verifier. Guide: 14-verify */
  notes: string;
}

export interface ProofCertificateV1 {
  /** The version of the certificate's format (`'proof-certificate.v1'`), and of the library. Guide: 14-verify */
  version: 'proof-certificate.v1';
  /** Which loan on which day. Guide: 14-verify */
  loanId: string;
  /** Which loan on which day. Guide: 14-verify */
  snapshotDate: string;
  /** `'CERTIFIED'` means internal runtime self-consistency & conservation invariants passed (not an external compliance audit). */
  status: 'CERTIFIED' | 'INVARIANT_FAILED';
  /** Clarifies scope (`'SELF_CONSISTENT_RUNTIME_INVARIANTS'`). */
  consistencyScope: string;
  /** True iff all runtime self-consistency invariant checks in `invariants` passed (not an external compliance audit). */
  allInvariantsProved: boolean;
  /** Count of non-fatal input warnings emitted during evaluation (#102). */
  warningCount: number;
  /** Sub-checks that were skipped or fell back to identity checks (empty `[]` when all independent checks ran, #117). */
  skippedChecks: string[];
  /** True when the independent `open_bills_closure_replay` check ran (#245 Item 4, ADR 0016). */
  closureChecked: boolean;
  /** The version of the certificate's format (`'proof-certificate.v1'`), and of the library. Guide: 14-verify */
  coreVersion: string;
  /** The seven checks. Guide: 14-verify */
  invariants: FormalInvariantCheck[];
  /** The active runtime invariant verifier that checks the report on every certification call. Guide: 14-verify */
  engines: ProofEngineCapability[];
}

// --- Initialization & Core Functions ---

/** Is it loaded? Guide: 01-quick-start */
export declare function isCoreReady(): boolean;
/** Loads the library. Call it once, before anything else. Guide: 01-quick-start */
export declare function init(moduleOrPath?: InitInput | Promise<InitInput>): Promise<void>;
/** Loads the library at once from a module or bytes that you already have. Guide: 01-quick-start */
export declare function initSync(module: SyncInitInput): void;

/** Which version calculates? Store it with every number. Guide: 01-quick-start */
export declare function coreVersion(): string;
/** The payment and the schedule of a simple monthly loan, in a strict format between two systems. Guide: 16-apr-and-single-calculations */
export declare function calculateFixedMonthly(request: FixedMonthlyInput | unknown): FixedMonthlySchedule | FixedMonthlyError;
/**
 * The payment and the schedule of a simple monthly loan.
 * @param startDate The first day, the amount in cents, and the number of monthly payments (1 to 360).
 * @param principalCents The first day, the amount in cents, and the number of monthly payments (1 to 360).
 * @param termMonths The first day, the amount in cents, and the number of monthly payments (1 to 360).
 * @param annualRateBps The rate in basis points. 1200 is 12%.
 * @param annualRatePct The rate in percent. It replaces `annualRateBps`.
 * Guide: 16-apr-and-single-calculations
 */
export declare function calculateLoanSchedule(startDate: string, principalCents: number, annualRateBps: number, termMonths: number, annualRatePct?: number): FixedMonthlySchedule;
/**
 * Does the event log of a test loan keep the rules of its product?
 * @param log The contract (a `calculateFixedMonthly` request), the product, the day, and the events with their numbers 1, 2, 3.
 * @param catalog Which products exist and what they allow. Keep it apart from the log.
 * Guide: 16-apr-and-single-calculations
 */
export declare function validateTransactionLog(log: unknown, catalog: unknown): TransactionLogResult;
/**
 * Does another ledger split each payment as the contract says?
 * @param loanCase One case, simple or full.
 * @param asOf The day the ledger was read. In the full case it replaces `snapshotDate`. A payment after it is refused in the simple case and not compared in the full case.
 * Guide: 14-verify
 */
export declare function verifyLoan(loanCase: VerifyCaseInput, asOf: string): VerifiedLoan;
/**
 * Does another ledger split each payment as the contract says?
 * @param cases A list of cases. Both kinds may stand in one list.
 * @param asOf The day the ledger was read. In the full case it replaces `snapshotDate`. A payment after it is refused in the simple case and not compared in the full case.
 * Guide: 14-verify
 */
export declare function verifyPortfolio(cases: VerifyCaseInput[], asOf: string): PortfolioReport;
/**
 * Why do two ledgers differ?
 * @param loanCase One case, simple or full.
 * @param asOf The day the ledger was read. In the full case it replaces `snapshotDate`. A payment after it is refused in the simple case and not compared in the full case.
 * Guide: 14-verify
 */
export declare function explainLoanDifferences(loanCase: VerifyCaseInput, asOf: string): LoanDifferenceExplanation;
/**
 * Why do two ledgers differ?
 * @param cases A list of cases. Both kinds may stand in one list.
 * @param asOf The day the ledger was read. In the full case it replaces `snapshotDate`. A payment after it is refused in the simple case and not compared in the full case.
 * Guide: 14-verify
 */
export declare function explainPortfolioDifferences(cases: VerifyCaseInput[], asOf: string): PortfolioExplanationReport;
/** Was every fee allowed, and does a statement agree? Guide: 18-fee-ledger */
export declare function replayFeeLedger(input: FeeLedgerInput): FeeLedgerResult;
/**
 * Was every fee allowed, and does a statement agree?
 * @param result The result of `replayFeeLedger`.
 * @param statement The numbers of the other system.
 * Guide: 18-fee-ledger
 */
export declare function compareFeeLedger(result: FeeLedgerResult, statement?: ServicerFeeStatement): FeeComparisonVerdict;
/**
 * What does each day count make of two dates, and may a period be split?
 * @param startDate The two dates. The last day is not counted.
 * @param endDate The two dates. The last day is not counted.
 * @param principalCents The balance and the rate.
 * @param annualRateBps The balance and the rate.
 * @param roundingMode Page 5. `'ROUND_HALF_EVEN'` when left out.
 * @param annualRatePct The rate in percent. It replaces `annualRateBps`.
 * Guide: 16-apr-and-single-calculations
 */
export declare function compareCalendars(startDate: string, endDate: string, principalCents: number, annualRateBps: number, roundingMode?: RoundingMode, annualRatePct?: number): CalendarComparisonReport;
/**
 * What does each rounding do to one number, or to a whole loan?
 * @param inputDecimal The number, as text.
 * @param decimals How many decimals to keep, 0 to 8. 2 rounds dollars to a cent.
 * Guide: 17-rounding-and-timing
 */
export declare function compareRoundingModes(inputDecimal: string, decimals: number): RoundingComparisonReport;
/** What does each rounding do to one number, or to a whole loan? Guide: 17-rounding-and-timing */
export declare function simulateRoundingLifecycle(input: RoundingSimulationInput): RoundingSimulationReport;
/**
 * How does the other system round?
 * @param principalCents Amount and number of monthly payments.
 * @param termMonths Amount and number of monthly payments.
 * @param annualRateBps The rate in basis points. Put 0 when you give `annualRatePct`.
 * @param observedInterestCents The interest of the other system for the first months, in order.
 * @param annualRatePct The rate in percent. It replaces `annualRateBps`.
 * @param contractPaymentCents The signed payment.
 * Guide: 17-rounding-and-timing
 */
export declare function inferRoundingPolicy(principalCents: number, annualRateBps: number, termMonths: number, observedInterestCents: number[], annualRatePct?: number, contractPaymentCents?: number | null): RoundingForensicsReport;
/** What does the time of a payment change? Guide: 17-rounding-and-timing */
export declare function evaluatePaymentTiming(input: TimingEvaluationInput): TimingEvaluationReport;
/**
 * On which day does the other system credit payments?
 * @param input The same input as for `evaluatePaymentTiming`.
 * @param observedInterestCents The interest of the whole period in the other system.
 * Guide: 17-rounding-and-timing
 */
export declare function inferPaymentTiming(input: TimingEvaluationInput, observedInterestCents: number): TimingForensicsReport;
/**
 * What does each day count make of two dates, and may a period be split?
 * @param startDate The beginning, the day in the middle, and the end.
 * @param midDate The beginning, the day in the middle, and the end.
 * @param endDate The beginning, the day in the middle, and the end.
 * Guide: 16-apr-and-single-calculations
 */
export declare function checkCalendarAdditivity(startDate: string, midDate: string, endDate: string): CalendarAdditivityReport;
/**
 * A payoff from a balance and two dates, without a loan.
 * @param principalCents The principal after the last payment.
 * @param annualRateBps The rate. `annualRatePct` is the last argument, may be left out, and wins when it is there.
 * @param annualRatePct The rate. `annualRatePct` is the last argument, may be left out, and wins when it is there.
 * @param lastPaymentDate Interest is counted from the first date to the second.
 * @param payoffDate Interest is counted from the first date to the second.
 * @param convention The day count, and how the interest is rounded to a cent (page 5).
 * @param roundingMode The day count, and how the interest is rounded to a cent (page 5).
 * @param unpaidFeesCents Fees to add. 0 if you leave it out.
 * Guide: 11-payoff
 */
export declare function calculatePayoffQuote(principalCents: number, annualRateBps: number, lastPaymentDate: string, payoffDate: string, convention: DayCountConvention, roundingMode: RoundingMode, unpaidFeesCents?: number, annualRatePct?: number): PayoffQuoteReport;
/** Daily interest payment by payment, without bills. Guide: 17-rounding-and-timing */
export declare function replayDsiLoan(input: DsiInput): DsiReport;
/** Daily interest payment by payment, without bills. Guide: 17-rounding-and-timing */
export declare function evaluateDsiThreeView(input: DsiReamortInput): DsiReamortReport;
/** Everything about one loan on one day: bills, payments, balance, payoff, days late, APR. Guide: 01-quick-start, 13-report */
export declare function evaluateServicingLoan(input: ServicingLoanInput): ServicingEvaluationReport;
/**
 * Everything about each loan of a list. A bad loan does not stop the others.
 * @param inputs A list of `ServicingLoanInput`. Each loan keeps its own `snapshotDate`. Duplicate loan `id` values are refused per item with `status: 'ERROR'`.
 * @param options Settings for all loans of this call.
 * Guide: 15-portfolios
 */
export declare function evaluateServicingPortfolio(inputs: ServicingLoanInput[], options?: ServicingPortfolioOptions): ServicingPortfolioReport;
/**
 * What closes the loan on each of the next days?
 * @param input The loan, as for `evaluateServicingLoan`.
 * @param fromDate The first and the last day. Both are included.
 * @param throughDate The first and the last day. Both are included.
 * Guide: 11-payoff
 */
export declare function generatePayoffSchedule(input: ServicingLoanInput, fromDate: string, throughDate: string): PayoffScheduleReport;
export interface CompareInterestMethodRule {
  /**
   * A name for the side.
   * Use it when: You show the result to people.
   * Left out: The billing model and the day count
   * Guide: 14-verify
   */
  label?: string;
  /**
   * These replace the settings of the loan on this side (pages 4 and 5).
   * Use it when: You compare them.
   * Left out: As in `loan`
   * Guide: 14-verify
   */
  billingModel?: BillingModel;
  /** `MONTHLY_ON_BALANCE` only (#178): `'RECEIVED'` (default) or `'DUE_DATE'` (scheduled principal leaves interest basis on its due date). */
  regularPaymentsCountFrom?: RegularPaymentCountRule;
  /**
   * These replace the settings of the loan on this side (pages 4 and 5).
   * Use it when: You compare them.
   * Left out: As in `loan`
   * Guide: 14-verify
   */
  convention?: DayCountConvention;
  /**
   * These replace the settings of the loan on this side (pages 4 and 5).
   * Use it when: You compare them.
   * Left out: As in `loan`
   * Guide: 14-verify
   */
  roundingMode?: RoundingMode;
  /**
   * These replace the settings of the loan on this side (pages 4 and 7). `creditUnusedDaysOnPayoff` accepts `false`, `'SAME_DAY'`, or `true`.
   * Use it when: You compare them.
   * Left out: As in `loan`
   * Guide: 14-verify
   */
  earlyPaymentWindowDays?: number;
  /**
   * These replace the settings of the loan on this side (pages 4 and 7). `creditUnusedDaysOnPayoff` accepts `false`, `'SAME_DAY'`, or `true`.
   * Use it when: You compare them.
   * Left out: As in `loan`
   * Guide: 14-verify
   */
  partialMonths?: PartialMonthRule;
  /**
   * These replace the settings of the loan on this side (pages 4 and 7). `creditUnusedDaysOnPayoff` accepts `false`, `'SAME_DAY'`, or `true`.
   * Use it when: You compare them.
   * Left out: As in `loan`
   * Guide: 14-verify
   */
  creditUnusedDaysOnPayoff?: boolean | 'SAME_DAY';
  /**
   * These replace the settings of the loan on this side (pages 4 and 7). `creditUnusedDaysOnPayoff` accepts `false`, `'SAME_DAY'`, or `true`.
   * Use it when: You compare them.
   * Left out: As in `loan`
   * Guide: 14-verify
   */
  earlyInstallments?: EarlyInstallmentRule;
  /**
   * These replace the settings of the loan on this side (pages 4 and 5).
   * Use it when: You compare them.
   * Left out: As in `loan`
   * Guide: 14-verify
   */
  interestRoundingRule?: DsiInterestRoundingRule;
}

export interface CompareInterestMethodsInput {
  /**
   * A `ServicingLoanInput`. Here some fields may be missing: `id`, `name`, `snapshotDate`, `billingModel`, `convention`, `roundingMode` and `allocationStrategy`.
   * Left out: Required. The missing fields come from `a`, then `DAILY_SIMPLE_INTEREST`, `THIRTY_360`, `ROUND_HALF_UP`, `FIFO`.
   * Guide: 14-verify
   */
  loan: Partial<ServicingLoanInput> & {
    id?: string;
    name?: string;
    startDate: string;
    principalCents: number;
    termMonths: number;
  };
  /**
   * The payments. They replace `loan.deposits`.
   * Use it when: You keep the payments apart from the loan.
   * Left out: `loan.deposits`
   * Guide: 14-verify
   */
  deposits?: ServicingDeposit[];
  /** What is different on each side. Guide: 14-verify */
  a: CompareInterestMethodRule;
  /** What is different on each side. Guide: 14-verify */
  b: CompareInterestMethodRule;
  /**
   * Both sides are paid off on this day, each with its own payoff.
   * Use it when: You want the whole cost up to a payoff.
   * Left out: No payoff. `snapshotDate` counts.
   * Guide: 14-verify
   */
  closeOn?: string;
}

export interface ComparedPaymentRow {
  /** Which payment, when, and whether it is the payoff of `closeOn`. Guide: 14-verify */
  depositId: string;
  /** Which payment, when, and whether it is the payoff of `closeOn`. Guide: 14-verify */
  effectiveDate: string;
  /** Which payment, when, and whether it is the payoff of `closeOn`. Guide: 14-verify */
  isClosingPayoff: boolean;
  /** The interest part on each side. Guide: 14-verify */
  aInterestCents: number;
  /** The interest part on each side. Guide: 14-verify */
  bInterestCents: number;
  /** The interest part on each side. Guide: 14-verify */
  interestDiffCents: number;
  /** The principal part on each side. Guide: 14-verify */
  aPrincipalCents: number;
  /** The principal part on each side. Guide: 14-verify */
  bPrincipalCents: number;
  /** The principal part on each side. Guide: 14-verify */
  principalDiffCents: number;
  /** The principal after the payment. Guide: 14-verify */
  aBalanceAfterCents: number;
  /** The principal after the payment. Guide: 14-verify */
  bBalanceAfterCents: number;
  /** The principal after the payment. Guide: 14-verify */
  balanceDiffCents: number;
  /** A short text about the likely reason. A hint for people, not a code. Guide: 14-verify */
  cause: string | null;
}

export interface ComparedPayoffSummary {
  /** Only with `closeOn`: the day of the payoff. Guide: 14-verify */
  closeOn: string;
  /** The payoff on each side. Guide: 14-verify */
  aPayoffCents: number;
  /** The payoff on each side. Guide: 14-verify */
  bPayoffCents: number;
  /** The payoff on each side. Guide: 14-verify */
  payoffDiffCents: number;
  /** The interest inside the payoff. Guide: 14-verify */
  aPayoffInterestCents: number;
  /** The interest inside the payoff. Guide: 14-verify */
  bPayoffInterestCents: number;
  /** The interest inside the payoff. Guide: 14-verify */
  payoffInterestDiffCents: number;
}

export interface CompareInterestMethodsReport {
  /** Version, loan, the two names, the day. Guide: 14-verify */
  coreVersion: string;
  /** Version, loan, the two names, the day. Guide: 14-verify */
  loanId: string;
  /** Version, loan, the two names, the day. Guide: 14-verify */
  aLabel: string;
  /** Version, loan, the two names, the day. Guide: 14-verify */
  bLabel: string;
  /** Version, loan, the two names, the day. Guide: 14-verify */
  snapshotDate: string;
  /** One line per payment. All differences are a minus b. Guide: 14-verify */
  payments: ComparedPaymentRow[];
  /** All interest paid. The answer to "what does the other method cost?" Guide: 14-verify */
  aTotalInterestCents: number;
  /** All interest paid. The answer to "what does the other method cost?" Guide: 14-verify */
  bTotalInterestCents: number;
  /** All interest paid. The answer to "what does the other method cost?" Guide: 14-verify */
  totalInterestDiffCents: number;
  /** The principal at the end. 0 with `closeOn`. Guide: 14-verify */
  aEndingPrincipalCents: number;
  /** The principal at the end. 0 with `closeOn`. Guide: 14-verify */
  bEndingPrincipalCents: number;
  /** The principal at the end. 0 with `closeOn`. Guide: 14-verify */
  endingPrincipalDiffCents: number;
  /** Only with `closeOn`: the day of the payoff. Guide: 14-verify */
  payoff?: ComparedPayoffSummary;
}

export interface MonthEndBucketActivity {
  /**
   * New interest or fees. In `principal`: interest or fees that were added to the balance. When unpaid interest is capitalized (`ADD_TO_PRINCIPAL`), the moved interest appears in `principal.*.chargedCents` and reduces `interest.*.chargedCents` (which can make `interest.*.chargedCents` negative in that period).
   * Guide: 15-portfolios
   */
  chargedCents: number;
  /** What payments paid, without money that was sent back. Negative when a payment was returned. Guide: 15-portfolios */
  paidCents: number;
  /** Given up with `FORGIVE`, or written off as a small balance. Guide: 15-portfolios */
  forgivenCents: number;
  /** Fees that were waived. Guide: 15-portfolios */
  waivedCents: number;
  /** Money sent back to the customer. For your information: it is already left out of `paidCents`. Guide: 15-portfolios */
  refundedCents: number;
  /** `interestAdjustments` and `balanceModifications`. Guide: 15-portfolios */
  correctedCents: number;
  /** Charged minus paid, forgiven and waived, plus corrected. Guide: 15-portfolios */
  netChangeCents: number;
}

export interface MonthEndBucketRollforward {
  /** The balance the day before `from`, as it was known on that day. It is the closing of the period before. Guide: 15-portfolios */
  openingCents: number;
  /** What was entered in this period but belongs to an earlier one. Book it apart. Guide: 15-portfolios */
  corrections: MonthEndBucketActivity;
  /** The business of this period. Guide: 15-portfolios */
  activity: MonthEndBucketActivity;
  /** The balance at the end of `through`. Guide: 15-portfolios */
  closingCents: number;
}

export interface MonthEndTotalsInput {
  /**
   * The loan with all its payments, changes and fees so far. `snapshotDate` is required but not used here.
   * Use it when: `monthEndTotals`.
   * Guide: 15-portfolios
   */
  loan: ServicingLoanInput;
  /**
   * The first and the last day of the period. Both count.
   * Use it when: Always. It can be a month, a quarter or one day.
   * Guide: 15-portfolios
   */
  from: string;
  /**
   * The first and the last day of the period. Both count.
   * Use it when: Always. It can be a month, a quarter or one day.
   * Guide: 15-portfolios
   */
  through: string;
  /**
   * Counts what was entered up to this day.
   * Use it when: You close March on April 3 and want payments of March that were entered on April 1 and 2 to count as March.
   * Left out: `through`
   * Guide: 15-portfolios
   */
  enteredThrough?: string;
}

export interface MonthEndTotalsReport {
  /** What was asked. Guide: 15-portfolios */
  coreVersion: string;
  /** What was asked. Guide: 15-portfolios */
  loanId: string;
  /** What was asked. Guide: 15-portfolios */
  from: string;
  /** What was asked. Guide: 15-portfolios */
  through: string;
  /** What was asked. Guide: 15-portfolios */
  enteredThrough: string;
  /** The three parts of the books. Money set aside is in `principal`. Guide: 15-portfolios */
  principal: MonthEndBucketRollforward;
  /** The three parts of the books. Money set aside is in `principal`. Guide: 15-portfolios */
  interest: MonthEndBucketRollforward;
  /** The three parts of the books. Money set aside is in `principal`. Guide: 15-portfolios */
  fees: MonthEndBucketRollforward;
}

export interface MonthEndPortfolioTotalsInput {
  /**
   * A list of such loans.
   * Use it when: `monthEndPortfolioTotals`.
   * Guide: 15-portfolios
   */
  loans: ServicingLoanInput[];
  /**
   * The first and the last day of the period. Both count.
   * Use it when: Always. It can be a month, a quarter or one day.
   * Guide: 15-portfolios
   */
  from: string;
  /**
   * The first and the last day of the period. Both count.
   * Use it when: Always. It can be a month, a quarter or one day.
   * Guide: 15-portfolios
   */
  through: string;
  /**
   * Counts what was entered up to this day.
   * Use it when: You close March on April 3 and want payments of March that were entered on April 1 and 2 to count as March.
   * Left out: `through`
   * Guide: 15-portfolios
   */
  enteredThrough?: string;
}

export type MonthEndPortfolioItem =
  | {
      /** One line per loan: which one, and `'OK'` or `'ERROR'`. Guide: 15-portfolios */
      status: 'OK';
      /** One line per loan: which one, and `'OK'` or `'ERROR'`. Guide: 15-portfolios */
      loanId: string;
      /** The totals of this loan, or what is wrong with it. Guide: 15-portfolios */
      report: MonthEndTotalsReport;
    }
  | {
      /** One line per loan: which one, and `'OK'` or `'ERROR'`. Guide: 15-portfolios */
      status: 'ERROR';
      /** One line per loan: which one, and `'OK'` or `'ERROR'`. Guide: 15-portfolios */
      loanId: string;
      /** The totals of this loan, or what is wrong with it. Guide: 15-portfolios */
      error: string;
    };

export interface MonthEndPortfolioTotalsReport {
  /** What was asked. Guide: 15-portfolios */
  coreVersion: string;
  /** What was asked. Guide: 15-portfolios */
  from: string;
  /** What was asked. Guide: 15-portfolios */
  through: string;
  /** What was asked. Guide: 15-portfolios */
  enteredThrough: string;
  /** How many loans came in, were calculated, were refused. The totals hold only those that were calculated. Guide: 15-portfolios */
  totalLoans: number;
  /** How many loans came in, were calculated, were refused. The totals hold only those that were calculated. Guide: 15-portfolios */
  succeeded: number;
  /** How many loans came in, were calculated, were refused. The totals hold only those that were calculated. Guide: 15-portfolios */
  failed: number;
  /** The sums over all loans, built like those of one loan. Guide: 15-portfolios */
  principal: MonthEndBucketRollforward;
  /** The sums over all loans, built like those of one loan. Guide: 15-portfolios */
  interest: MonthEndBucketRollforward;
  /** The sums over all loans, built like those of one loan. Guide: 15-portfolios */
  fees: MonthEndBucketRollforward;
  /** One line per loan: which one, and `'OK'` or `'ERROR'`. Guide: 15-portfolios */
  items: MonthEndPortfolioItem[];
}

export interface OwnerShareSpec {
  /** Name and share. 9000 is 90%. Guide: 15-portfolios */
  id: string;
  /** Name and share. 9000 is 90%. Guide: 15-portfolios */
  shareBps: number;
  /**
   * The first and the last day of this share. Both count. The day of the payment decides, not the day on which interest was earned.
   * Use it when: A share was sold or bought.
   * Left out: From the first day, or until the end
   * Guide: 15-portfolios
   */
  from?: string;
  /**
   * The first and the last day of this share. Both count. The day of the payment decides, not the day on which interest was earned.
   * Use it when: A share was sold or bought.
   * Left out: From the first day, or until the end
   * Guide: 15-portfolios
   */
  until?: string;
}

export interface OwnerSplitCashFlow {
  /**
   * Of a cash flow: which payment, and its day. Give a return the same `depositId` as its payment, so the same servicing fee is given back.
   * Use it when: With `payments`.
   * Guide: 15-portfolios
   */
  depositId: string;
  /**
   * Of a cash flow: which payment, and its day. Give a return the same `depositId` as its payment, so the same servicing fee is given back.
   * Use it when: With `payments`.
   * Guide: 15-portfolios
   */
  effectiveDate: string;
  /**
   * How it was split. Negative for a return.
   * Use it when: With `payments`.
   * Guide: 15-portfolios
   */
  feesCents: number;
  /**
   * How it was split. Negative for a return.
   * Use it when: With `payments`.
   * Guide: 15-portfolios
   */
  interestCents: number;
  /**
   * How it was split. Negative for a return.
   * Use it when: With `payments`.
   * Guide: 15-portfolios
   */
  principalCents: number;
  /**
   * The principal before this payment.
   * Use it when: You take a servicing fee.
   * Left out: No servicing fee for this payment
   * Guide: 15-portfolios
   */
  principalBeforeCents?: number;
  /**
   * The days since the payment before.
   * Use it when: You take a servicing fee. Give it at least for the first payment, when there is no `report`.
   * Left out: Counted from the payment before; 30 for the first one
   * Guide: 15-portfolios
   */
  daysInPeriod?: number;
}

/**
 * - `OWNERS`: Fees are split like everything else. The default.
 * - `SERVICER`: Fees stay with the servicer (`servicerFeesCents`).
 * Guide: 15-portfolios
 */
export type OwnerSplitFeesRecipient = 'OWNERS' | 'SERVICER';

export interface SplitBetweenOwnersInput {
  /**
   * The report of `evaluateServicingLoan`, with the section `DEPOSIT_TRACES`. Payments that count on `snapshotDate` are split. Returned payments are left out.
   * Use it when: The normal way.
   * Left out: Give `payments`
   * Guide: 15-portfolios
   */
  report?: ServicingEvaluationReport;
  /**
   * Your own list of cash flows. It replaces the payments of the report.
   * Use it when: The split was already booked in another system, or you must show a payment and its return as two lines.
   * Left out: The payments of `report`
   * Guide: 15-portfolios
   */
  payments?: OwnerSplitCashFlow[];
  /** Who owns which part, and when. On every payment day the shares must add up to 100%. Guide: 15-portfolios */
  owners: OwnerShareSpec[];
  /**
   * The fee for servicing, a yearly part of the principal: 1 is 1%, 100 basis points are 1%. It is taken from the interest before the split.
   * Use it when: The owners pay the servicer out of the interest.
   * Left out: No fee
   * Guide: 15-portfolios
   */
  servicingFeeAnnualBps?: number;
  /**
   * The fee for servicing, a yearly part of the principal: 1 is 1%, 100 basis points are 1%. It is taken from the interest before the split.
   * Use it when: The owners pay the servicer out of the interest.
   * Left out: No fee
   * Guide: 15-portfolios
   */
  servicingFeeAnnualPct?: number;
  /**
   * The days of the year for this fee.
   * Use it when: The agreement says 360.
   * Left out: 365, or what `servicingFeeConvention` says
   * Guide: 15-portfolios
   */
  servicingFeeYearDays?: number;
  /** Optional day-count convention for servicing fee strip accrual (e.g. `'THIRTY_360'` for 1/12 monthly strip, #121). */
  servicingFeeConvention?: DayCountConvention;
  /** Who receives payment fees (`'OWNERS'` default, or `'SERVICER'`, #121). */
  lateFeesTo?: OwnerSplitFeesRecipient;
  /**
   * How the running totals are rounded (page 5).
   * Use it when: The agreement says so.
   * Left out: `'ROUND_HALF_UP'`
   * Guide: 15-portfolios
   */
  roundingMode?: RoundingMode;
}

export interface OwnerPaymentShare {
  /** The part of each owner of this day. Guide: 15-portfolios */
  ownerId: string;
  /** The part of each owner of this day. Guide: 15-portfolios */
  shareBps: number;
  /** The payment before the split. In `shares` and `ownerTotals`: the part of this owner. Guide: 15-portfolios */
  feesCents: number;
  /** The interest of this owner, and everything together. This is what you send to the owner. Guide: 15-portfolios */
  interestCents: number;
  /** The payment before the split. In `shares` and `ownerTotals`: the part of this owner. Guide: 15-portfolios */
  principalCents: number;
  /** The interest of this owner, and everything together. This is what you send to the owner. Guide: 15-portfolios */
  totalCents: number;
}

export interface OwnerSplitPaymentRow {
  /** Which payment, and when. Guide: 15-portfolios */
  depositId: string;
  /** Which payment, and when. Guide: 15-portfolios */
  effectiveDate: string;
  /** The payment before the split. In `shares` and `ownerTotals`: the part of this owner. Guide: 15-portfolios */
  feesCents: number;
  /** Late fees that the servicer keeps. Guide: 15-portfolios */
  servicerFeesCents: number;
  /** The payment before the split. In `shares` and `ownerTotals`: the part of this owner. Guide: 15-portfolios */
  grossInterestCents: number;
  /** The servicing fee, and the interest left for the owners. When the interest is smaller than the fee, the rest of the fee waits for the next payment. Guide: 15-portfolios */
  servicingFeeCents: number;
  /** The servicing fee, and the interest left for the owners. When the interest is smaller than the fee, the rest of the fee waits for the next payment. Guide: 15-portfolios */
  netInterestCents: number;
  /** The payment before the split. In `shares` and `ownerTotals`: the part of this owner. Guide: 15-portfolios */
  principalCents: number;
  /** The part of each owner of this day. Guide: 15-portfolios */
  shares: OwnerPaymentShare[];
}

export interface OwnerTotalSummary {
  /** The part of each owner of this day. Guide: 15-portfolios */
  ownerId: string;
  /** The payment before the split. In `shares` and `ownerTotals`: the part of this owner. Guide: 15-portfolios */
  feesCents: number;
  /** The interest of this owner, and everything together. This is what you send to the owner. Guide: 15-portfolios */
  interestCents: number;
  /** The payment before the split. In `shares` and `ownerTotals`: the part of this owner. Guide: 15-portfolios */
  principalCents: number;
  /** The interest of this owner, and everything together. This is what you send to the owner. Guide: 15-portfolios */
  totalCents: number;
}

export interface SplitBetweenOwnersReport {
  /** Version and loan. Guide: 15-portfolios */
  coreVersion: string;
  /** Version and loan. Guide: 15-portfolios */
  loanId: string;
  /** What the servicer keeps in all. Guide: 15-portfolios */
  totalServicingFeeCents: number;
  /** What the servicer keeps in all. Guide: 15-portfolios */
  totalServicerFeesCents: number;
  /** One line per payment. Guide: 15-portfolios */
  payments: OwnerSplitPaymentRow[];
  /** One line per owner: the shares of all payments together. Guide: 15-portfolios */
  ownerTotals: OwnerTotalSummary[];
}

export interface FindModificationTermsInput {
  /** The loan with its payments so far, as for `evaluateServicingLoan`. Guide: 09-changes */
  loan: ServicingLoanInput;
  /** The day of the new agreement and its first due date. Guide: 09-changes */
  effectiveDate: string;
  /** The day of the new agreement and its first due date. Guide: 09-changes */
  firstDueDate: string;
  /** The payment to reach. Guide: 09-changes */
  targetPaymentCents: number;
  /**
   * The lowest rate you may offer.
   * Use it when: The rate may go down.
   * Left out: The rate stays
   * Guide: 09-changes
   */
  minAnnualRatePct?: number;
  /**
   * How many payments may be added.
   * Use it when: The loan may get longer.
   * Left out: 0
   * Guide: 09-changes
   */
  maxAddedPayments?: number;
  /**
   * The most payments the new schedule may have in all.
   * Use it when: A rule limits the total.
   * Left out: No limit beyond `maxAddedPayments`
   * Guide: 09-changes
   */
  maxTotalPayments?: number;
  /**
   * How much principal may be set aside.
   * Use it when: You may defer principal.
   * Left out: 0
   * Guide: 09-changes
   */
  maxSetAsideCents?: number;
  /**
   * What happens to unpaid interest and to the bills past due, as in a `MODIFY` change.
   * Use it when: The offer drops them or adds them to the principal.
   * Left out: `'KEEP'` for both
   * Guide: 09-changes
   */
  unpaidInterest?: ModifyUnpaidInterestRule;
  /**
   * What happens to unpaid interest and to the bills past due, as in a `MODIFY` change.
   * Use it when: The offer drops them or adds them to the principal.
   * Left out: `'KEEP'` for both
   * Guide: 09-changes
   */
  pastDueBills?: ModifyPastDueBillsRule;
  /**
   * The steps in which the rate goes down. 25 tries quarter percents.
   * Use it when: You only offer round rates.
   * Left out: 1 (0.01%)
   * Guide: 09-changes
   */
  rateStepBps?: number;
}

export interface FindModificationTermsReport {
  /** For your records. Guide: 09-changes */
  coreVersion: string;
  /** For your records. Guide: 09-changes */
  loanId: string;
  /** `false` means that even the farthest terms you allowed are above the target. The rest of the report then shows those terms. Look at it first. Guide: 09-changes */
  reachedTarget: boolean;
  /** What you asked for and what the terms give. Guide: 09-changes */
  targetPaymentCents: number;
  /** What you asked for and what the terms give. Guide: 09-changes */
  achievedPaymentCents: number;
  /** The terms it found. Guide: 09-changes */
  annualRatePct: number;
  /** The terms it found. Guide: 09-changes */
  payments: number;
  /** The principal the new payments are calculated on. Guide: 09-changes */
  newPrincipalCents: number;
  /** The terms it found. Guide: 09-changes */
  setAsideCents: number;
  /** The end of the new schedule. The last payment includes what was set aside. Guide: 09-changes */
  lastDueDate: string;
  /** The end of the new schedule. The last payment includes what was set aside. Guide: 09-changes */
  lastPaymentCents: number;
  /** All interest from here to the end, to compare offers. Guide: 09-changes */
  totalRemainingInterestCents: number;
  /** The change to put into `changes` when the borrower agrees. Guide: 09-changes */
  proposedChange: ServicingChange;
}

/** Does the report agree with itself? Guide: 14-verify */
export declare function certifyServicingLoan(input: ServicingLoanInput): ProofCertificateV1;
/** What would this loan cost under another method? Guide: 14-verify */
export declare function compareInterestMethods(input: CompareInterestMethodsInput): CompareInterestMethodsReport;
/** What was charged, paid and corrected in one month, for one loan? Guide: 15-portfolios */
export declare function monthEndTotals(input: MonthEndTotalsInput): MonthEndTotalsReport;
/** What was charged, paid and corrected in one month, for a list of loans? Guide: 15-portfolios */
export declare function monthEndPortfolioTotals(input: MonthEndPortfolioTotalsInput): MonthEndPortfolioTotalsReport;
/** Which owner gets how much of a payment? Guide: 15-portfolios */
export declare function splitBetweenOwners(input: SplitBetweenOwnersInput): SplitBetweenOwnersReport;
/** Which terms bring the payment down to an amount the borrower can pay? Guide: 09-changes */
export declare function findModificationTerms(input: FindModificationTermsInput): FindModificationTermsReport;

// --- Phase A: Closed-End Extensions (Appendix J, M-3, D-4, Compounding, E-1) ---

/**
 * - `MONTHLY`: 12 periods a year.
 * - `SEMI_MONTHLY`: 24 a year.
 * - `BI_WEEKLY`: 26 a year.
 * - `WEEKLY`: 52 a year.
 * - `EVERY_FOUR_WEEKS`: 13 a year.
 * - `BI_MONTHLY`: 6 a year.
 * - `QUARTERLY`: 4 a year.
 * - `SEMI_ANNUAL`: 2 a year.
 * - `ANNUAL`: 1 a year.
 * - `SINGLE_PAYMENT`: The whole term is one period.
 * - `CUSTOM_DAYS`: A period of `customPeriodLength` days.
 * - `CUSTOM_MONTHS`: A period of `customPeriodLength` months.
 * Guide: 16-apr-and-single-calculations
 */
export type AprUnitPeriod =
  | 'MONTHLY'
  | 'SEMI_MONTHLY'
  | 'BI_WEEKLY'
  | 'WEEKLY'
  | 'EVERY_FOUR_WEEKS'
  | 'BI_MONTHLY'
  | 'QUARTERLY'
  | 'SEMI_ANNUAL'
  | 'ANNUAL'
  | 'SINGLE_PAYMENT'
  | 'CUSTOM_DAYS'
  | 'CUSTOM_MONTHS';

export interface DatedCashFlow {
  /** Day and amount of one of them. Guide: 16-apr-and-single-calculations */
  date: string;
  /** Day and amount of one of them. Guide: 16-apr-and-single-calculations */
  amountCents: number;
}

/**
 * Single-payment APR unit-period basis per Reg Z Appendix J `(b)(5)(vi)`.
 * `'ACTUAL_DAYS'` uses `365 / actual_days` for terms under one year; terms of one year or more
 * always follow `(b)(5)(v)` (`months / 12` for whole leftover months, `days / 365` otherwise).
 */
export type SinglePaymentBasis = 'WHOLE_MONTHS' | 'ACTUAL_DAYS';

export interface DatedAprInput {
  /**
   * The money the customer gets, with its days.
   * Use it when: Always. Several lines when the money goes out in parts.
   * Guide: 16-apr-and-single-calculations
   */
  advances: DatedCashFlow[];
  /**
   * What the customer pays, with its days.
   * Use it when: Always. All scheduled payments, not those really made.
   * Guide: 16-apr-and-single-calculations
   */
  payments: DatedCashFlow[];
  /**
   * Finance charges paid at or before the start, for example an origination fee kept back from the money.
   * Use it when: There is such a fee.
   * Left out: 0
   * Guide: 16-apr-and-single-calculations
   */
  prepaidFinanceChargeCents?: number;
  /**
   * The unit period of Appendix J: the usual distance between two payments.
   * Use it when: You check another calculation that names its unit period, or the dates mislead.
   * Left out: Found from the dates. Normally right.
   * Guide: 16-apr-and-single-calculations
   */
  unitPeriod?: AprUnitPeriod | null;
  /**
   * The length of the unit period, in days or months.
   * Use it when: `unitPeriod` is `'CUSTOM_DAYS'` or `'CUSTOM_MONTHS'`.
   * Left out: Refused with these two
   * Guide: 16-apr-and-single-calculations
   */
  customPeriodLength?: number | null;
  /**
   * How a loan with one payment is counted.
   * Use it when: A loan with one payment and a term under one year.
   * Left out: `'WHOLE_MONTHS'`
   * Guide: 16-apr-and-single-calculations
   */
  singlePaymentBasis?: SinglePaymentBasis | null;
}

export interface DatedAprReport {
  /** The APR. The second one is rounded to a basis point. 0 when the payments do not even return the money. Guide: 16-apr-and-single-calculations */
  annualPercentageRatePct: number;
  /** The APR. The second one is rounded to a basis point. 0 when the payments do not even return the money. Guide: 16-apr-and-single-calculations */
  annualPercentageRateBps: number;
  /** How many unit periods a year has. Look here when the APR is not what you expect. Guide: 16-apr-and-single-calculations */
  periodsPerYear: number;
  /** The day of the first advance. Guide: 16-apr-and-single-calculations */
  startOfTerm: string;
  /** The money given, and the same without the prepaid charge. Guide: 16-apr-and-single-calculations */
  totalAdvancesCents: number;
  /** The money given, and the same without the prepaid charge. Guide: 16-apr-and-single-calculations */
  amountFinancedCents: number;
  /** All payments, and what the credit costs in all. Guide: 16-apr-and-single-calculations */
  totalOfPaymentsCents: number;
  /** All payments, and what the credit costs in all. Guide: 16-apr-and-single-calculations */
  financeChargeCents: number;
  /** How many of each were counted. Guide: 16-apr-and-single-calculations */
  advanceCount: number;
  /** How many of each were counted. Guide: 16-apr-and-single-calculations */
  paymentCount: number;
}

/**
 * - `UNIFIED`: One count over the whole period, by the day count. The default.
 * - `BEFORE_FULL_MONTHS`: Counts full months back from the end. The odd days are at the beginning. A full month is one twelfth of a year, an odd day 1/360 (1/365 with `'ACTUAL_365'`).
 * - `AFTER_FULL_MONTHS`: Counts full months from the start. The odd days are at the end.
 * Guide: 16-apr-and-single-calculations
 */
export type OddDaysPlacement = 'UNIFIED' | 'BEFORE_FULL_MONTHS' | 'AFTER_FULL_MONTHS';
/**
 * - `NONE`: Simple interest. The default.
 * - `DAILY`: Interest is added every day.
 * - `MONTHLY`: Interest is added every month.
 * - `SEMI_ANNUAL`: Interest is added every six months.
 * Guide: 16-apr-and-single-calculations
 */
export type InterestCompounding = 'NONE' | 'DAILY' | 'MONTHLY' | 'SEMI_ANNUAL';

export interface PeriodInterestInput {
  /** The period and the balance. The last day is not counted. Guide: 16-apr-and-single-calculations */
  startDate: string;
  /** The period and the balance. The last day is not counted. Guide: 16-apr-and-single-calculations */
  endDate: string;
  /** The period and the balance. The last day is not counted. Guide: 16-apr-and-single-calculations */
  principalCents: number;
  /**
   * The rate, in percent or in basis points.
   * Use it when: Give one.
   * Left out: 0%, without a warning
   * Guide: 16-apr-and-single-calculations
   */
  annualRateBps?: number;
  /**
   * The rate, in percent or in basis points.
   * Use it when: Give one.
   * Left out: 0%, without a warning
   * Guide: 16-apr-and-single-calculations
   */
  annualRatePct?: number | null;
  /**
   * Day count and rounding (page 5).
   * Use it when: Give them always.
   * Left out: `'ACTUAL_ACTUAL'` and `'ROUND_HALF_EVEN'`
   * Guide: 16-apr-and-single-calculations
   */
  convention?: DayCountConvention;
  /**
   * Day count and rounding (page 5).
   * Use it when: Give them always.
   * Left out: `'ACTUAL_ACTUAL'` and `'ROUND_HALF_EVEN'`
   * Guide: 16-apr-and-single-calculations
   */
  roundingMode?: RoundingMode;
  /**
   * How the days beyond full months are counted.
   * Use it when: The period is longer than a month and the state or the contract says how. Not possible with `'ACTUAL_ACTUAL_ICMA'` and `'THIRTY_ACTUAL'`.
   * Left out: `'UNIFIED'`
   * Guide: 16-apr-and-single-calculations
   */
  oddDaysPlacement?: OddDaysPlacement;
  /**
   * Leaves out February 29.
   * Use it when: The contract says that leap days bear no interest.
   * Left out: `false`
   * Guide: 16-apr-and-single-calculations
   */
  ignoreLeapDay?: boolean;
  /**
   * Interest on interest inside the period.
   * Use it when: The contract asks for it. Most consumer loans do not.
   * Left out: `'NONE'`
   * Guide: 16-apr-and-single-calculations
   */
  interestCompounding?: InterestCompounding;
  /**
   * The day of the month from which the periods run.
   * Use it when: With `'ACTUAL_ACTUAL_ICMA'`, or for due dates at the end of the month.
   * Left out: The day of `startDate`
   * Guide: 16-apr-and-single-calculations
   */
  dueDay?: number | null;
}

export interface PeriodInterestReport {
  /** What was used, with the defaults filled in. Guide: 16-apr-and-single-calculations */
  startDate: string;
  /** What was used, with the defaults filled in. Guide: 16-apr-and-single-calculations */
  endDate: string;
  /** What was used, with the defaults filled in. Guide: 16-apr-and-single-calculations */
  principalCents: number;
  /** What was used, with the defaults filled in. Guide: 16-apr-and-single-calculations */
  annualRatePct: number;
  /** What was used, with the defaults filled in. Guide: 16-apr-and-single-calculations */
  convention: DayCountConvention;
  /** What was used, with the defaults filled in. Guide: 16-apr-and-single-calculations */
  roundingMode: RoundingMode;
  /** What was used, with the defaults filled in. Guide: 16-apr-and-single-calculations */
  oddDaysPlacement: OddDaysPlacement;
  /** What was used, with the defaults filled in. Guide: 16-apr-and-single-calculations */
  ignoreLeapDay: boolean;
  /** What was used, with the defaults filled in. Guide: 16-apr-and-single-calculations */
  interestCompounding: InterestCompounding;
  /** How the period was cut. With `'UNIFIED'` all days are in `oddDays`. Guide: 16-apr-and-single-calculations */
  fullMonths: number;
  /** How the period was cut. With `'UNIFIED'` all days are in `oddDays`. Guide: 16-apr-and-single-calculations */
  oddDays: number;
  /** How many leap days were left out. Guide: 16-apr-and-single-calculations */
  leapDaysIgnored: number;
  /** The interest without compounding, and what compounding added. Guide: 16-apr-and-single-calculations */
  simpleInterestCents: number;
  /** The interest. Guide: 16-apr-and-single-calculations */
  interestCents: number;
  /** The interest without compounding, and what compounding added. Guide: 16-apr-and-single-calculations */
  compoundingDeltaCents: number;
  /** The yearly rate with compounding. Guide: 16-apr-and-single-calculations */
  effectiveAnnualRatePct: number;
}

/**
 * - `ACTUARIAL`: Interest is earned on the balance that was still open. The default.
 * - `RULE_OF_78`: The first months earn the most: 12 of 78 parts in the first month of a year. The customer gets back less.
 * Guide: 16-apr-and-single-calculations
 */
export type PrecomputedRebateMethod = 'ACTUARIAL' | 'RULE_OF_78';

export interface PrecomputedRebateInput {
  /** The amount, and all interest of the contract. Guide: 16-apr-and-single-calculations */
  principalCents: number;
  /** The amount, and all interest of the contract. Guide: 16-apr-and-single-calculations */
  totalPrecomputedInterestCents: number;
  /** The whole term (1 to 480), and the months that have passed. Guide: 16-apr-and-single-calculations */
  totalMonths: number;
  /** The whole term (1 to 480), and the months that have passed. Guide: 16-apr-and-single-calculations */
  elapsedMonths: number;
  /**
   * The rate of the contract.
   * Use it when: With `'ACTUARIAL'`.
   * Left out: Refused with `'ACTUARIAL'`
   * Guide: 16-apr-and-single-calculations
   */
  annualRateBps?: number;
  /**
   * The rate of the contract.
   * Use it when: With `'ACTUARIAL'`.
   * Left out: Refused with `'ACTUARIAL'`
   * Guide: 16-apr-and-single-calculations
   */
  annualRatePct?: number | null;
  /**
   * How the earned part is counted.
   * Use it when: The contract or the law names it.
   * Left out: `'ACTUARIAL'`
   * Guide: 16-apr-and-single-calculations
   */
  method?: PrecomputedRebateMethod;
  /**
   * Page 5.
   * Use it when: The contract says so.
   * Left out: `'ROUND_HALF_EVEN'`
   * Guide: 16-apr-and-single-calculations
   */
  roundingMode?: RoundingMode;
}

export interface PrecomputedRebateReport {
  /** What was used, and the months left. Guide: 16-apr-and-single-calculations */
  method: PrecomputedRebateMethod;
  /** What was used, and the months left. Guide: 16-apr-and-single-calculations */
  totalMonths: number;
  /** What was used, and the months left. Guide: 16-apr-and-single-calculations */
  elapsedMonths: number;
  /** What was used, and the months left. Guide: 16-apr-and-single-calculations */
  remainingMonths: number;
  /** What was used, and the months left. Guide: 16-apr-and-single-calculations */
  totalPrecomputedInterestCents: number;
  /** What the lender keeps, and what goes back to the customer. Guide: 16-apr-and-single-calculations */
  earnedInterestCents: number;
  /** What the lender keeps, and what goes back to the customer. Guide: 16-apr-and-single-calculations */
  unearnedRebateCents: number;
  /**
   * `RULE_OF_78_PROHIBITED_OVER_61_MONTHS`: this method is not allowed for such a consumer loan. `ACTUARIAL_RATE_DOES_NOT_MATCH_PRECOMPUTED_INTEREST`: the rate and the interest do not belong together, so check the input.
   * Guide: 16-apr-and-single-calculations
   */
  warnings: string[];
}

/** The APR of any dated advances and payments. Guide: 16-apr-and-single-calculations */
export declare function calculateDatedApr(input: DatedAprInput): DatedAprReport;
/** The interest between two dates. Guide: 16-apr-and-single-calculations */
export declare function calculatePeriodInterest(input: PeriodInterestInput): PeriodInterestReport;
/** The interest to give back when a precomputed loan ends early. Guide: 16-apr-and-single-calculations */
export declare function calculatePrecomputedRebate(input: PrecomputedRebateInput): PrecomputedRebateReport;

// --- Phase B: Mortgage Servicing (RESPA Escrow, HPA PMI/MIP, ARM, Buydowns) ---

export interface EscrowDisbursement {
  /** The calendar month, 1 to 12. Guide: 19-mortgages */
  month: number;
  /** The amount. Guide: 19-mortgages */
  amountCents: number;
  /**
   * A note.
   * Use it when: You want to know the lines apart.
   * Left out: None
   * Guide: 19-mortgages
   */
  label?: string;
}

export interface RespaEscrowInput {
  /** The money in the account on the day of the check. It may be negative. Guide: 19-mortgages */
  startingBalanceCents: number;
  /**
   * The deposit used for the look ahead.
   * Use it when: You want to test another amount.
   * Left out: One twelfth of the disbursements
   * Guide: 19-mortgages
   */
  monthlyDepositCents?: number | null;
  /**
   * Months of deposits that must always stay in the account: 0, 1 or 2. More is refused, because the federal limit is one sixth of a year.
   * Use it when: State law or the agreement allows less than two.
   * Left out: 2
   * Guide: 19-mortgages
   */
  cushionMonths?: number | null;
  /**
   * The calendar month of the first of the 12 months, 1 to 12.
   * Use it when: The year of the account does not start in January.
   * Left out: 1
   * Guide: 19-mortgages
   */
  startMonth?: number | null;
  /** What will be paid out in the next 12 months. Guide: 19-mortgages */
  disbursements: EscrowDisbursement[];
  /**
   * Over how many months a shortage is paid back, 1 to 60.
   * Use it when: You give more time. The federal rule asks for at least 12 months when the shortage is one monthly deposit or more.
   * Left out: 12
   * Guide: 19-mortgages
   */
  shortageSpreadMonths?: number | null;
  /**
   * How cents are rounded (page 5).
   * Use it when: Your system rounds in another way.
   * Left out: `'ROUND_HALF_EVEN'`
   * Guide: 19-mortgages
   */
  roundingMode?: RoundingMode;
}

export interface RespaEscrowMonthRow {
  /** 1 to 12, and the calendar month. Guide: 19-mortgages */
  step: number;
  /** 1 to 12, and the calendar month. Guide: 19-mortgages */
  month: number;
  /** The balance of an account that starts with $0. Guide: 19-mortgages */
  trialBalanceCents: number;
  /** The balance the account should have at the end of the month. Guide: 19-mortgages */
  targetBalanceCents: number;
  /** The month with the real starting balance and the base deposit, before a shortage is paid back. Guide: 19-mortgages */
  openingBalanceCents: number;
  /** The month with the real starting balance and the base deposit, before a shortage is paid back. Guide: 19-mortgages */
  depositCents: number;
  /** The month with the real starting balance and the base deposit, before a shortage is paid back. Guide: 19-mortgages */
  disbursementCents: number;
  /** The month with the real starting balance and the base deposit, before a shortage is paid back. Guide: 19-mortgages */
  endingBalanceCents: number;
}

export interface RespaEscrowReport {
  /** The values used. Guide: 19-mortgages */
  startMonth: number;
  /** The values used. Guide: 19-mortgages */
  cushionMonths: number;
  /** The bills of the year, and one twelfth of them. Guide: 19-mortgages */
  annualDisbursementsCents: number;
  /** The bills of the year, and one twelfth of them. Guide: 19-mortgages */
  baseMonthlyDepositCents: number;
  /** The cushion in cents. Guide: 19-mortgages */
  targetCushionCents: number;
  /** The lowest point of the year for an account that starts with $0. Guide: 19-mortgages */
  lowestTrialBalanceCents: number;
  /** The cushion minus that lowest point: what should be in the account today. Guide: 19-mortgages */
  requiredStartingBalanceCents: number;
  /** What is in it, and the difference. Guide: 19-mortgages */
  actualStartingBalanceCents: number;
  /** What is in it, and the difference. Guide: 19-mortgages */
  varianceCents: number;
  /** The difference as a positive number, in the field it belongs to. Guide: 19-mortgages */
  shortageCents: number;
  /** The difference as a positive number, in the field it belongs to. Guide: 19-mortgages */
  surplusCents: number;
  /** What the account is below zero on the day of the analysis: money the servicer has advanced (12 CFR 1024.17(b)). */
  deficiencyCents: number;
  /** The lowest balance of the next 12 months with `monthlyDepositCents`. Below zero: the servicer will have to advance money. */
  lowestProjectedBalanceCents: number;
  /** `true` from a surplus of $50.00 on. The federal rule then asks for a refund within 30 days. Guide: 19-mortgages */
  surplusRefundRequired: boolean;
  /** The part of the shortage to pay each month. Guide: 19-mortgages */
  shortageMonthlyRecoveryCents: number;
  /** The new monthly escrow payment: deposit plus that part. Guide: 19-mortgages */
  recommendedMonthlyPaymentCents: number;
  /** The 12 months. Guide: 19-mortgages */
  months: RespaEscrowMonthRow[];
}

/**
 * - `BORROWER_PAID_CONVENTIONAL`: The premium is the same every month, from the original loan amount. None at 80% or less. Ends at 78% or at half of the term.
 * - `FHA_MIP`: A one-time premium, then a monthly one. It runs for the whole loan above 90% of the value, else for 11 years. The monthly amount uses the average unpaid principal balance of each loan year per HUD Handbook 4000.1 / 24 CFR 203.284.
 * Guide: 19-mortgages
 */
export type PmiType = 'BORROWER_PAID_CONVENTIONAL' | 'FHA_MIP';

export interface PmiScheduleInput {
  /** The loan as signed. Up to 480 months. Extra payments are not part of this plan. Guide: 19-mortgages */
  startDate: string;
  /** The value at the start: the lower of price and appraisal. Guide: 19-mortgages */
  originalPropertyValueCents: number;
  /** The loan as signed. Up to 480 months. Extra payments are not part of this plan. Guide: 19-mortgages */
  originalLoanAmountCents: number;
  /**
   * The rate of the loan.
   * Use it when: Give one.
   * Left out: Required (refused if both are missing)
   * Guide: 19-mortgages
   */
  annualRateBps?: number;
  /**
   * The rate of the loan.
   * Use it when: Give one.
   * Left out: Required (refused if both are missing)
   * Guide: 19-mortgages
   */
  annualRatePct?: number | null;
  /** The loan as signed. Up to 480 months. Extra payments are not part of this plan. Guide: 19-mortgages */
  termMonths: number;
  /** The yearly premium in basis points, 0 to 1000: 50 is 0.5%. Guide: 19-mortgages */
  pmiAnnualRateBps: number;
  /**
   * Which rules.
   * Use it when: FHA loans.
   * Left out: `'BORROWER_PAID_CONVENTIONAL'`
   * Guide: 19-mortgages
   */
  pmiType?: PmiType;
  /**
   * The one-time FHA premium in basis points of the loan. Only for `FHA_MIP`.
   * Use it when: It is not the usual 1.75%.
   * Left out: 175
   * Guide: 19-mortgages
   */
  fhaUpfrontMipBps?: number | null;
  /**
   * How cents are rounded (page 5).
   * Use it when: Your system rounds in another way.
   * Left out: `'ROUND_HALF_EVEN'`
   * Guide: 19-mortgages
   */
  roundingMode?: RoundingMode;
}

export interface PmiPeriodRow {
  /** The payment. Guide: 19-mortgages */
  period: number;
  /** The payment. Guide: 19-mortgages */
  dueDate: string;
  /** The balance before and after it, and what is left in percent of the original value. Guide: 19-mortgages */
  openingBalanceCents: number;
  /** The balance before and after it, and what is left in percent of the original value. Guide: 19-mortgages */
  closingBalanceCents: number;
  /** The balance before and after it, and what is left in percent of the original value. Guide: 19-mortgages */
  ltvBps: number;
  /** If this payment has a premium, and how much. Guide: 19-mortgages */
  pmiActive: boolean;
  /** If this payment has a premium, and how much. Guide: 19-mortgages */
  monthlyPmiCents: number;
}

export interface PmiScheduleReport {
  /** The rules used, and loan divided by value: 9000 is 90%. Guide: 19-mortgages */
  pmiType: PmiType;
  /** The rules used, and loan divided by value: 9000 is 90%. Guide: 19-mortgages */
  originalLtvBps: number;
  /** The one-time FHA premium. 0 for a conventional loan. Guide: 19-mortgages */
  upfrontMipCents: number;
  /** The payment after which the plan is at 80%: from then on the borrower may ask to end the insurance. Guide: 19-mortgages */
  borrowerRequest80Period: number | null;
  /** The payment after which the plan is at 80%: from then on the borrower may ask to end the insurance. Guide: 19-mortgages */
  borrowerRequest80Date: string | null;
  /** The payment after which the plan is at 78%. Guide: 19-mortgages */
  autoTermination78Period: number | null;
  /** The payment after which the plan is at 78%. Guide: 19-mortgages */
  autoTermination78Date: string | null;
  /** Half of the term. Guide: 19-mortgages */
  midpointPeriod: number;
  /** The last payment with insurance. `null` when there is none, or when it never ends. Guide: 19-mortgages */
  effectiveAutoTerminationPeriod: number | null;
  /** The last payment with insurance. `null` when there is none, or when it never ends. Guide: 19-mortgages */
  effectiveAutoTerminationDate: string | null;
  /** `true`: FHA insurance that never ends. Guide: 19-mortgages */
  lifeOfLoanMip: boolean;
  /** All monthly premiums. The one-time premium is not in it. Guide: 19-mortgages */
  totalPmiPaidCents: number;
  /** One line per payment. For FHA loans ignore the 80% and 78% fields; only the "effective" ones count. Guide: 19-mortgages */
  periods: PmiPeriodRow[];
}

export interface ArmIndexObservation {
  /** The number of the payment from which this index counts. Guide: 19-mortgages */
  effectivePeriod: number;
  /** The index in basis points. Take the value the agreement names, often the one 45 days before the reset. Guide: 19-mortgages */
  indexBps: number;
}

export interface ArmScheduleInput {
  /** The loan. Up to 480 months. Guide: 19-mortgages */
  startDate: string;
  /** The loan. Up to 480 months. Guide: 19-mortgages */
  principalCents: number;
  /** The loan. Up to 480 months. Guide: 19-mortgages */
  termMonths: number;
  /**
   * The rate at the start.
   * Use it when: Give one.
   * Left out: 0%, with no warning
   * Guide: 19-mortgages
   */
  initialAnnualRateBps?: number;
  /**
   * The rate at the start.
   * Use it when: Give one.
   * Left out: 0%, with no warning
   * Guide: 19-mortgages
   */
  initialAnnualRatePct?: number | null;
  /** How many payments have the first rate: 60 for a 5/1. The first reset is one payment later. Guide: 19-mortgages */
  fixedPeriods: number;
  /** Payments between resets, 1 to 120: 12 for once a year, 6 for a 5/6. Guide: 19-mortgages */
  adjustmentIntervalPeriods: number;
  /** Added to the index, up to 5000. Guide: 19-mortgages */
  marginBps: number;
  /**
   * The index, with the payment from which it counts. A reset takes the newest one so far.
   * Use it when: From the first reset on.
   * Left out: The first rate stays
   * Guide: 19-mortgages
   */
  indexRatesBps?: ArmIndexObservation[];
  /** The largest step at the first reset, up or down. Guide: 19-mortgages */
  initialCapBps: number;
  /** The largest step at every later reset. Guide: 19-mortgages */
  periodicCapBps: number;
  /** The rate never goes more than this above the first rate. Guide: 19-mortgages */
  lifetimeCapBps: number;
  /**
   * The rate never goes below this.
   * Use it when: The agreement has a lowest rate; often it is the margin.
   * Left out: 0
   * Guide: 19-mortgages
   */
  lifetimeFloorBps?: number;
  /**
   * Rounds index plus margin to the nearest step: `0.125` for one eighth.
   * Use it when: The agreement rounds the rate.
   * Left out: Not rounded
   * Guide: 19-mortgages
   */
  rateRoundingIncrementPct?: number | null;
  /**
   * The payment never rises by more than this at a reset: 750 is 7.5%. What the payment does not cover is added to the balance.
   * Use it when: Older loans with a payment cap.
   * Left out: No payment cap
   * Guide: 19-mortgages
   */
  paymentCapBps?: number | null;
  /**
   * When the balance would pass this percentage of the original amount (100 to 200), the payment is worked out again without the cap.
   * Use it when: Together with `paymentCapBps`.
   * Left out: No such limit
   * Guide: 19-mortgages
   */
  negAmortCapPct?: number | null;
  /**
   * How cents are rounded (page 5).
   * Use it when: Your system rounds in another way.
   * Left out: `'ROUND_HALF_EVEN'`
   * Guide: 19-mortgages
   */
  roundingMode?: RoundingMode;
}

export interface ArmPeriodRow {
  /** The payment. Guide: 19-mortgages */
  period: number;
  /** The payment. Guide: 19-mortgages */
  dueDate: string;
  /** The rate of the month. The percentage is exact, basis points are rounded. Guide: 19-mortgages */
  annualRateBps: number;
  /** The rate of the month. The percentage is exact, basis points are rounded. Guide: 19-mortgages */
  annualRatePct: number;
  /** `true` on the payments with a reset. Guide: 19-mortgages */
  isReset: boolean;
  /**
   * Why the payment was worked out again: `SCHEDULED_RATE_RESET`, `PAYMENT_CAP_RESET` (the payment cap held it down) or `NEG_AMORT_CAP_RECAST`. Else `null`.
   * Guide: 19-mortgages
   */
  recastReason: string | null;
  /** The payment and its parts. Guide: 19-mortgages */
  openingBalanceCents: number;
  /** The payment and its parts. Guide: 19-mortgages */
  interestCents: number;
  /** The payment and its parts. Guide: 19-mortgages */
  principalCents: number;
  /** The payment and its parts. Guide: 19-mortgages */
  paymentCents: number;
  /** The payment and its parts. Guide: 19-mortgages */
  closingBalanceCents: number;
}

export interface ArmScheduleReport {
  /** The first rate, the highest and the lowest one possible. Guide: 19-mortgages */
  initialAnnualRateBps: number;
  /** The first rate, the highest and the lowest one possible. Guide: 19-mortgages */
  lifetimeCeilingBps: number;
  /** The first rate, the highest and the lowest one possible. Guide: 19-mortgages */
  lifetimeFloorBps: number;
  /** The sums over the whole term. Guide: 19-mortgages */
  totalInterestCents: number;
  /** The sums over the whole term. Guide: 19-mortgages */
  totalPaymentCents: number;
  /** The lowest and highest rate that came up. Guide: 19-mortgages */
  maxRateBps: number;
  /** The lowest and highest rate that came up. Guide: 19-mortgages */
  minRateBps: number;
  /** The highest balance. Above the original amount means unpaid interest was added. Guide: 19-mortgages */
  peakBalanceCents: number;
  /** Payments at which `negAmortCapPct` was reached. Guide: 19-mortgages */
  negAmortRecastPeriods: number[];
  /** One line per payment. Guide: 19-mortgages */
  periods: ArmPeriodRow[];
}

export interface BuydownScheduleInput {
  /** The loan. Guide: 19-mortgages */
  startDate: string;
  /** The loan. Guide: 19-mortgages */
  principalCents: number;
  /** The loan. Guide: 19-mortgages */
  termMonths: number;
  /**
   * The rate in the note.
   * Use it when: Give one.
   * Left out: 0%, with no warning
   * Guide: 19-mortgages
   */
  noteAnnualRateBps?: number;
  /**
   * The rate in the note.
   * Use it when: Give one.
   * Left out: 0%, with no warning
   * Guide: 19-mortgages
   */
  noteAnnualRatePct?: number | null;
  /** How much lower the rate is in year 1, 2 and so on, up to 10 years: `[200, 100]` for a 2-1, `[300, 200, 100]` for a 3-2-1. Guide: 19-mortgages */
  yearlyReductionsBps: number[];
  /**
   * How cents are rounded (page 5).
   * Use it when: Your system rounds in another way.
   * Left out: `'ROUND_HALF_EVEN'`
   * Guide: 19-mortgages
   */
  roundingMode?: RoundingMode;
}

export interface BuydownPeriodRow {
  /** The payment. Guide: 19-mortgages */
  period: number;
  /** The payment. Guide: 19-mortgages */
  dueDate: string;
  /** The rate of the note, and the one the borrower's payment is worked out with. Guide: 19-mortgages */
  noteRateBps: number;
  /** The rate of the note, and the one the borrower's payment is worked out with. Guide: 19-mortgages */
  effectiveRateBps: number;
  /** The full payment, the borrower's part and the part from the account. Guide: 19-mortgages */
  notePaymentCents: number;
  /** The full payment, the borrower's part and the part from the account. Guide: 19-mortgages */
  borrowerPaymentCents: number;
  /** The full payment, the borrower's part and the part from the account. Guide: 19-mortgages */
  subsidyDrawCents: number;
  /** What is then left in the account. Guide: 19-mortgages */
  subsidyBalanceAfterCents: number;
}

export interface BuydownScheduleReport {
  /** The rate and the payment of the note. Guide: 19-mortgages */
  noteAnnualRateBps: number;
  /** The rate and the payment of the note. Guide: 19-mortgages */
  noteMonthlyPaymentCents: number;
  /** What must be in the account at the start. Guide: 19-mortgages */
  totalSubsidyEscrowCents: number;
  /** What the borrower pays in all, and what the note asks for. Guide: 19-mortgages */
  totalBorrowerPaymentsCents: number;
  /** What the borrower pays in all, and what the note asks for. Guide: 19-mortgages */
  totalNotePaymentsCents: number;
  /** What is left of the account. 0 when all is right. Guide: 19-mortgages */
  endingSubsidyBalanceCents: number;
  /** One line per payment. Guide: 19-mortgages */
  periods: BuydownPeriodRow[];
}

export interface MortgageInvariantCheck {
  /** The check: `INV_RESPA_ESCROW_CONSERVATION`, `INV_HPA_PMI_THRESHOLDS`, `INV_ARM_CAP_BOUNDS` or `INV_BUYDOWN_SUBSIDY_CONSERVATION`. Guide: 19-mortgages */
  id: string;
  /** The result, and the parts of the check. Guide: 19-mortgages */
  passed: boolean;
  /** The result, and the parts of the check. Guide: 19-mortgages */
  detail: string;
}

export interface MortgageCertificationInput {
  /**
   * The inputs you gave to `analyzeRespaEscrow`, `evaluatePmiSchedule`, `evaluateArmSchedule` and `evaluateBuydownSchedule`.
   * Use it when: Give the ones you use, at least one.
   * Left out: Not checked
   * Guide: 19-mortgages
   */
  escrow?: RespaEscrowInput | null;
  /**
   * The inputs you gave to `analyzeRespaEscrow`, `evaluatePmiSchedule`, `evaluateArmSchedule` and `evaluateBuydownSchedule`.
   * Use it when: Give the ones you use, at least one.
   * Left out: Not checked
   * Guide: 19-mortgages
   */
  pmi?: PmiScheduleInput | null;
  /**
   * The inputs you gave to `analyzeRespaEscrow`, `evaluatePmiSchedule`, `evaluateArmSchedule` and `evaluateBuydownSchedule`.
   * Use it when: Give the ones you use, at least one.
   * Left out: Not checked
   * Guide: 19-mortgages
   */
  arm?: ArmScheduleInput | null;
  /**
   * The inputs you gave to `analyzeRespaEscrow`, `evaluatePmiSchedule`, `evaluateArmSchedule` and `evaluateBuydownSchedule`.
   * Use it when: Give the ones you use, at least one.
   * Left out: Not checked
   * Guide: 19-mortgages
   */
  buydown?: BuydownScheduleInput | null;
}

export interface MortgageCertificationReport {
  /** `'CERTIFIED'`, or `'INVARIANT_FAILED'`. Guide: 19-mortgages */
  status: string;
  /** `true` when all checks passed. Guide: 19-mortgages */
  allInvariantsProved: boolean;
  /** One line per check. Guide: 19-mortgages */
  invariants: MortgageInvariantCheck[];
}

/** Is there enough in the escrow account for the next year? Guide: 19-mortgages */
export declare function analyzeRespaEscrow(input: RespaEscrowInput): RespaEscrowReport;
/** What does mortgage insurance cost, and when does it end? Guide: 19-mortgages */
export declare function evaluatePmiSchedule(input: PmiScheduleInput): PmiScheduleReport;
/** The rate and the payment after each reset. Guide: 19-mortgages */
export declare function evaluateArmSchedule(input: ArmScheduleInput): ArmScheduleReport;
/** Who pays how much while a buydown lasts? Guide: 19-mortgages */
export declare function evaluateBuydownSchedule(input: BuydownScheduleInput): BuydownScheduleReport;
/** Do these mortgage results agree with themselves? Guide: 19-mortgages */
export declare function certifyMortgageServicing(input: MortgageCertificationInput): MortgageCertificationReport;

// --- Phase C: Revolving Credit, Credit Cards & HELOCs ---

/**
 * - `AVERAGE_DAILY_BALANCE`: Interest on the average balance of all days, rounded once.
 * - `DAILY_BALANCE`: Interest of every day, rounded each day, then added up. Interest is not put on the balance each day.
 * - `ADJUSTED_BALANCE`: Interest on the opening balance minus payments and credits. New charges bear none.
 * - `PREVIOUS_BALANCE`: Interest on the opening balance. Payments don't help until the next period.
 * Guide: 20-cards-and-credit-lines
 */
export type RevolvingBalanceMethod =
  | 'AVERAGE_DAILY_BALANCE'
  | 'DAILY_BALANCE'
  | 'ADJUSTED_BALANCE'
  | 'PREVIOUS_BALANCE';

/**
 * - `PURCHASE`: The only kind that is free of interest by default when statements are paid in full.
 * - `CASH_ADVANCE`: Interest from the first day.
 * - `BALANCE_TRANSFER`: Interest from the first day.
 * - `PROMO`: Interest from the first day, usually with a rate of 0. The library does not know when the offer ends: move the balance to another bucket on that day.
 * Guide: 20-cards-and-credit-lines
 */
export type RevolvingBucketKind = 'PURCHASE' | 'CASH_ADVANCE' | 'BALANCE_TRANSFER' | 'PROMO';
/**
 * - `CHARGE`: Raises the balance.
 * - `FEE`: Raises the balance too. It is counted in its own total.
 * - `CREDIT`: Lowers one balance.
 * - `PAYMENT`: Lowers the balances by the rule above.
 * Guide: 20-cards-and-credit-lines
 */
export type RevolvingTxKind = 'CHARGE' | 'PAYMENT' | 'FEE' | 'CREDIT';

export interface RevolvingBucketInput {
  /** Your name for the balance. Each one only once. Guide: 20-cards-and-credit-lines */
  id: string;
  /**
   * What kind of balance.
   * Use it when: It is not from purchases.
   * Left out: `'PURCHASE'`
   * Guide: 20-cards-and-credit-lines
   */
  kind?: RevolvingBucketKind;
  /**
   * The balance at the start of the period.
   * Use it when: From the second statement on.
   * Left out: 0
   * Guide: 20-cards-and-credit-lines
   */
  openingBalanceCents?: number;
  /**
   * The rate of this balance.
   * Use it when: Give one.
   * Left out: Required (refused if both are missing)
   * Guide: 20-cards-and-credit-lines
   */
  annualRateBps?: number;
  /**
   * The rate of this balance.
   * Use it when: Give one.
   * Left out: Required (refused if both are missing)
   * Guide: 20-cards-and-credit-lines
   */
  annualRatePct?: number | null;
  /**
   * `true`: this balance can be free of interest when the statement is paid.
   * Use it when: Your agreement differs from the usual rule.
   * Left out: `true` for `PURCHASE`, else `false`
   * Guide: 20-cards-and-credit-lines
   */
  graceEligible?: boolean | null;
}

export interface RevolvingTransaction {
  /** The day it counts. On the same day charges, fees and credits come before payments. Guide: 20-cards-and-credit-lines */
  date: string;
  /** What it is. Guide: 20-cards-and-credit-lines */
  kind: RevolvingTxKind;
  /** The amount, always positive. Guide: 20-cards-and-credit-lines */
  amountCents: number;
  /**
   * The balance it belongs to.
   * Use it when: Always, except for a `PAYMENT`. On a payment it is ignored: the split follows the rule above.
   * Left out: Refused, except for a payment
   * Guide: 20-cards-and-credit-lines
   */
  bucketId?: string | null;
}

export interface RevolvingCycleInput {
  /** The first and last day of the statement. Both count. 1 to 366 days. Guide: 20-cards-and-credit-lines */
  cycleStartDate: string;
  /** The first and last day of the statement. Both count. 1 to 366 days. Guide: 20-cards-and-credit-lines */
  cycleEndDate: string;
  /**
   * Which balance bears interest.
   * Use it when: The agreement names another method.
   * Left out: `'AVERAGE_DAILY_BALANCE'`
   * Guide: 20-cards-and-credit-lines
   */
  balanceMethod?: RevolvingBalanceMethod;
  /**
   * Days in a year for the daily rate, 360 to 366.
   * Use it when: The agreement divides by 360, or by 366 in a leap year.
   * Left out: 365
   * Guide: 20-cards-and-credit-lines
   */
  yearBasisDays?: number | null;
  /**
   * The limit. It only sets `overLimit`, nothing is refused.
   * Use it when: You want to know.
   * Left out: Not checked
   * Guide: 20-cards-and-credit-lines
   */
  creditLimitCents?: number | null;
  /**
   * The balance of the last statement. Payments of this period must reach it for a period without interest.
   * Use it when: Together with `priorStatementPaidInFull`.
   * Left out: 0
   * Guide: 20-cards-and-credit-lines
   */
  priorStatementBalanceCents?: number;
  /** What the lender owes the cardholder when the cycle starts: `creditBalanceCents` of the cycle before. Charges, fees and interest use it up first. */
  openingCreditBalanceCents?: number;
  /**
   * The minimum payment of the last statement. It splits payments into the two parts above and decides on `lateFeeTriggered`.
   * Use it when: From the second statement on.
   * Left out: 0: all money goes to the highest rate, and no fee is due
   * Guide: 20-cards-and-credit-lines
   */
  priorMinPaymentDueCents?: number;
  /**
   * `true`: the statement before this one was paid in full.
   * Use it when: You offer a period without interest.
   * Left out: `false`: interest from the first day
   * Guide: 20-cards-and-credit-lines
   */
  priorStatementPaidInFull?: boolean;
  /**
   * The least it can be. It is never above the balance itself.
   * Use it when: Your agreement has another amount.
   * Left out: 2,500
   * Guide: 20-cards-and-credit-lines
   */
  minPaymentFloorCents?: number | null;
  /**
   * The next minimum payment as a part of the closing balance: 200 is 2%.
   * Use it when: Your agreement has another percentage.
   * Left out: 200
   * Guide: 20-cards-and-credit-lines
   */
  minPaymentPctBps?: number | null;
  /**
   * How cents are rounded (page 5).
   * Use it when: Your system rounds in another way.
   * Left out: `'ROUND_HALF_EVEN'`
   * Guide: 20-cards-and-credit-lines
   */
  roundingMode?: RoundingMode;
  /** One entry per rate, 1 to 32. Guide: 20-cards-and-credit-lines */
  buckets: RevolvingBucketInput[];
  /**
   * What happened in the period. Dates outside of it are refused.
   * Use it when: There were any.
   * Left out: None
   * Guide: 20-cards-and-credit-lines
   */
  transactions?: RevolvingTransaction[];
}

export interface RevolvingBucketResult {
  /** The balance and its rate. Guide: 20-cards-and-credit-lines */
  id: string;
  /** The balance and its rate. Guide: 20-cards-and-credit-lines */
  kind: RevolvingBucketKind;
  /** The balance and its rate. Guide: 20-cards-and-credit-lines */
  annualRateBps: number;
  /** If it can be free of interest, and if it was. Guide: 20-cards-and-credit-lines */
  graceEligible: boolean;
  /** If it can be free of interest, and if it was. Guide: 20-cards-and-credit-lines */
  graceApplied: boolean;
  /** The part of this balance in the statement. Guide: 20-cards-and-credit-lines */
  openingBalanceCents: number;
  /** The part of this balance in the statement. Guide: 20-cards-and-credit-lines */
  chargesCents: number;
  /** The part of this balance in the statement. Guide: 20-cards-and-credit-lines */
  feesCents: number;
  /** The part of this balance in the statement. Guide: 20-cards-and-credit-lines */
  creditsCents: number;
  /** What it got by the lowest-rate rule, by the highest-rate rule, and together. Guide: 20-cards-and-credit-lines */
  paymentsMinimumCents: number;
  /** What it got by the lowest-rate rule, by the highest-rate rule, and together. Guide: 20-cards-and-credit-lines */
  paymentsExcessCents: number;
  /** What it got by the lowest-rate rule, by the highest-rate rule, and together. Guide: 20-cards-and-credit-lines */
  totalPaymentsCents: number;
  /** Taken from the credit balance of the account. */
  creditBalanceUsedCents: number;
  /** Shown for every method, used only by the first one. Guide: 20-cards-and-credit-lines */
  averageDailyBalanceCents: number;
  /** The part of this balance in the statement. Guide: 20-cards-and-credit-lines */
  interestCents: number;
  /** The part of this balance in the statement. Guide: 20-cards-and-credit-lines */
  closingBalanceCents: number;
}

export interface RevolvingCycleReport {
  /** The period, its days and the method. Guide: 20-cards-and-credit-lines */
  cycleStartDate: string;
  /** The period, its days and the method. Guide: 20-cards-and-credit-lines */
  cycleEndDate: string;
  /** The period, its days and the method. Guide: 20-cards-and-credit-lines */
  cycleDays: number;
  /** The period, its days and the method. Guide: 20-cards-and-credit-lines */
  balanceMethod: RevolvingBalanceMethod;
  /** `true`: both conditions are met, no interest on the balances that can be free of it. Guide: 20-cards-and-credit-lines */
  gracePeriodSatisfied: boolean;
  /**
   * `true`: the last statement was not paid in full, so interest runs from the first day. This is why a customer who just paid everything still gets a small bill.
   * Guide: 20-cards-and-credit-lines
   */
  trailingInterestActive: boolean;
  /** The statement in one line: opening + charges + fees - credits - payments + interest = closing. Guide: 20-cards-and-credit-lines */
  openingTotalCents: number;
  /** The statement in one line: opening + charges + fees - credits - payments + interest = closing. Guide: 20-cards-and-credit-lines */
  totalChargesCents: number;
  /** The statement in one line: opening + charges + fees - credits - payments + interest = closing. Guide: 20-cards-and-credit-lines */
  totalFeesCents: number;
  /** The statement in one line: opening + charges + fees - credits - payments + interest = closing. Guide: 20-cards-and-credit-lines */
  totalCreditsCents: number;
  /** Everything paid in this cycle, also what was paid above the balance. */
  totalPaymentsCents: number;
  /** How much of the payments went by each rule. Guide: 20-cards-and-credit-lines */
  minimumPaymentAllocatedCents: number;
  /** How much of the payments went by each rule. Guide: 20-cards-and-credit-lines */
  excessPaymentAllocatedCents: number;
  /** The statement in one line: opening + charges + fees - credits - payments + interest = closing. Guide: 20-cards-and-credit-lines */
  totalInterestCents: number;
  /** The statement in one line: opening + charges + fees - credits - payments + interest = closing. Guide: 20-cards-and-credit-lines */
  closingTotalCents: number;
  /** What the lender owes the cardholder at the end: money paid or credited above the balance (12 CFR 1026.11). It is `openingCreditBalanceCents` of the next cycle. */
  creditBalanceCents: number;
  /** The minimum payment to print on this statement. Guide: 20-cards-and-credit-lines */
  newMinimumPaymentDueCents: number;
  /** `true`: the payments of this period are below `priorMinPaymentDueCents`. The day within the period is not checked, and no fee is added. Guide: 20-cards-and-credit-lines */
  lateFeeTriggered: boolean;
  /** `true`: the closing balance is above `creditLimitCents`. Guide: 20-cards-and-credit-lines */
  overLimit: boolean;
  /** The same numbers for each balance on its own. Guide: 20-cards-and-credit-lines */
  buckets: RevolvingBucketResult[];
}

export interface HelocDraw {
  /** The number of the month, 1 to `drawMonths`. The draw counts from the start of the month. Guide: 20-cards-and-credit-lines */
  period: number;
  /** The amount. Guide: 20-cards-and-credit-lines */
  amountCents: number;
}

export interface HelocRateReset {
  /** The first month with the new rate. In the repayment phase the payment is worked out again. Guide: 20-cards-and-credit-lines */
  effectivePeriod: number;
  /**
   * The new rate.
   * Use it when: Give one.
   * Left out: Required (refused if both are missing)
   * Guide: 20-cards-and-credit-lines
   */
  annualRateBps?: number;
  /**
   * The new rate.
   * Use it when: Give one.
   * Left out: Required (refused if both are missing)
   * Guide: 20-cards-and-credit-lines
   */
  annualRatePct?: number | null;
}

export interface HelocScheduleInput {
  /** The first day. The first payment is due one month later. Guide: 20-cards-and-credit-lines */
  startDate: string;
  /** The most that can be owed. A draw above it is refused. Guide: 20-cards-and-credit-lines */
  creditLimitCents: number;
  /**
   * What is already drawn at the start.
   * Use it when: The line is not empty.
   * Left out: 0
   * Guide: 20-cards-and-credit-lines
   */
  openingBalanceCents?: number;
  /** The length of both phases, together 1 to 480 months. Guide: 20-cards-and-credit-lines */
  drawMonths: number;
  /** The length of both phases, together 1 to 480 months. Guide: 20-cards-and-credit-lines */
  repaymentMonths: number;
  /**
   * The rate at the start.
   * Use it when: Give one.
   * Left out: Required (refused if both are missing)
   * Guide: 20-cards-and-credit-lines
   */
  annualRateBps?: number;
  /**
   * The rate at the start.
   * Use it when: Give one.
   * Left out: Required (refused if both are missing)
   * Guide: 20-cards-and-credit-lines
   */
  annualRatePct?: number | null;
  /**
   * The payment while drawing as a part of the balance, never less than the interest: 100 is 1%.
   * Use it when: The agreement asks for more than interest.
   * Left out: Only interest
   * Guide: 20-cards-and-credit-lines
   */
  drawMinPctBps?: number | null;
  /**
   * Money taken out, by month.
   * Use it when: There are any, or you plan them.
   * Left out: None
   * Guide: 20-cards-and-credit-lines
   */
  draws?: HelocDraw[];
  /**
   * New rates later on.
   * Use it when: The rate is variable.
   * Left out: The rate stays
   * Guide: 20-cards-and-credit-lines
   */
  rateResets?: HelocRateReset[];
  /**
   * How cents are rounded (page 5).
   * Use it when: Your system rounds in another way.
   * Left out: `'ROUND_HALF_EVEN'`
   * Guide: 20-cards-and-credit-lines
   */
  roundingMode?: RoundingMode;
}

export interface HelocPeriodRow {
  /** The month, its due date, and `'DRAW'` or `'REPAYMENT'`. Guide: 20-cards-and-credit-lines */
  period: number;
  /** The month, its due date, and `'DRAW'` or `'REPAYMENT'`. Guide: 20-cards-and-credit-lines */
  dueDate: string;
  /** The month, its due date, and `'DRAW'` or `'REPAYMENT'`. Guide: 20-cards-and-credit-lines */
  phase: string;
  /** The rate, rounded to basis points. The calculation uses the exact one. Guide: 20-cards-and-credit-lines */
  annualRateBps: number;
  /** The month. Interest is worked out on the opening balance plus the draw. Guide: 20-cards-and-credit-lines */
  openingBalanceCents: number;
  /** The month. Interest is worked out on the opening balance plus the draw. Guide: 20-cards-and-credit-lines */
  drawCents: number;
  /** The month. Interest is worked out on the opening balance plus the draw. Guide: 20-cards-and-credit-lines */
  interestCents: number;
  /** The month. Interest is worked out on the opening balance plus the draw. Guide: 20-cards-and-credit-lines */
  principalCents: number;
  /** The month. Interest is worked out on the opening balance plus the draw. Guide: 20-cards-and-credit-lines */
  paymentCents: number;
  /** The month. Interest is worked out on the opening balance plus the draw. Guide: 20-cards-and-credit-lines */
  closingBalanceCents: number;
}

export interface HelocScheduleReport {
  /** From your input. Guide: 20-cards-and-credit-lines */
  creditLimitCents: number;
  /** From your input. Guide: 20-cards-and-credit-lines */
  drawMonths: number;
  /** From your input. Guide: 20-cards-and-credit-lines */
  repaymentMonths: number;
  /** The highest balance. Guide: 20-cards-and-credit-lines */
  peakBalanceCents: number;
  /** What is paid back in the second phase. Guide: 20-cards-and-credit-lines */
  balanceAtRepaymentStartCents: number;
  /** The sums. The opening balance is not a draw. Guide: 20-cards-and-credit-lines */
  totalDrawsCents: number;
  /** The sums. The opening balance is not a draw. Guide: 20-cards-and-credit-lines */
  totalInterestCents: number;
  /** The sums. The opening balance is not a draw. Guide: 20-cards-and-credit-lines */
  totalPaymentCents: number;
  /** One line per month. Guide: 20-cards-and-credit-lines */
  periods: HelocPeriodRow[];
}

export interface RevolvingInvariantCheck {
  /**
   * The check: `INV_REVOLVING_BUCKET_CONSERVATION` (every balance adds up), `INV_CARD_ACT_EXCESS_ALLOCATION` (highest rate first) or `INV_HELOC_REPAYMENT_AMORTIZATION` (the line ends at 0).
   * Guide: 20-cards-and-credit-lines
   */
  id: string;
  /** The result, and the parts of the check. Guide: 20-cards-and-credit-lines */
  passed: boolean;
  /** The result, and the parts of the check. Guide: 20-cards-and-credit-lines */
  detail: string;
}

export interface RevolvingCertificationInput {
  /**
   * The inputs you gave to `evaluateRevolvingCycle` and `evaluateHelocSchedule`.
   * Use it when: At least one of them.
   * Left out: Not checked
   * Guide: 20-cards-and-credit-lines
   */
  cycle?: RevolvingCycleInput | null;
  /**
   * The inputs you gave to `evaluateRevolvingCycle` and `evaluateHelocSchedule`.
   * Use it when: At least one of them.
   * Left out: Not checked
   * Guide: 20-cards-and-credit-lines
   */
  heloc?: HelocScheduleInput | null;
}

export interface RevolvingCertificationReport {
  /** `'CERTIFIED'`, or `'INVARIANT_FAILED'`. Money above the balance, which is cut off, does not change it. Guide: 20-cards-and-credit-lines */
  status: string;
  /** `true` when all checks passed. Guide: 20-cards-and-credit-lines */
  allInvariantsProved: boolean;
  /** One line per check. Guide: 20-cards-and-credit-lines */
  invariants: RevolvingInvariantCheck[];
}

/** One statement of a credit card or a credit line. Guide: 20-cards-and-credit-lines */
export declare function evaluateRevolvingCycle(input: RevolvingCycleInput): RevolvingCycleReport;
/** A home equity line from the draw period to the end. Guide: 20-cards-and-credit-lines */
export declare function evaluateHelocSchedule(input: HelocScheduleInput): HelocScheduleReport;
/** Does the statement agree with itself? Guide: 20-cards-and-credit-lines */
export declare function certifyRevolvingAccount(input: RevolvingCertificationInput): RevolvingCertificationReport;

// --- Phase D: Commercial Credit Facilities, MCA & ASC 842 / IFRS 16 Leasing ---

export interface FacilityEvent {
  /** The number of the month, from 1. Guide: 21-commercial */
  period: number;
  /** The amount. Guide: 21-commercial */
  amountMinorUnits: number;
}

export interface FacilityTranche {
  /** Your name for the part. Guide: 21-commercial */
  id: string;
  /** Who is paid back first: 1 before 2. Guide: 21-commercial */
  priority: number;
  /** The full size of this part. The sum is not compared with the money drawn. Guide: 21-commercial */
  principalMinorUnits: number;
  /**
   * Accepted, but not used: all interest is worked out with the one rate of the facility. For parts with different rates call the function once per part.
   * Use it when: Not today.
   * Left out: Nothing changes
   * Guide: 21-commercial
   */
  annualRateBps?: number;
  /**
   * Accepted, but not used: all interest is worked out with the one rate of the facility. For parts with different rates call the function once per part.
   * Use it when: Not today.
   * Left out: Nothing changes
   * Guide: 21-commercial
   */
  annualRatePct?: number | null;
}

export interface CreditFacilityInput {
  /** The first day, and the length: 1 to 480 months. Guide: 21-commercial */
  startDate: string;
  /** The most that can be drawn. A draw above it is refused. Guide: 21-commercial */
  commitmentMinorUnits: number;
  /**
   * Decimals of the currency: 0 (yen), 2 (dollar) or 3 (dinar). It only comes back in the result.
   * Use it when: You show amounts of several currencies.
   * Left out: 2
   * Guide: 21-commercial
   */
  currencyMinorUnits?: number | null;
  /** The first day, and the length: 1 to 480 months. Guide: 21-commercial */
  termMonths: number;
  /**
   * The rate on the drawn money.
   * Use it when: Give one.
   * Left out: Required (refused if both are missing)
   * Guide: 21-commercial
   */
  annualRateBps?: number;
  /**
   * The rate on the drawn money.
   * Use it when: Give one.
   * Left out: Required (refused if both are missing)
   * Guide: 21-commercial
   */
  annualRatePct?: number | null;
  /**
   * The yearly fee on the money not drawn, up to 1000: 50 is 0.5%.
   * Use it when: The agreement has a commitment fee.
   * Left out: 0
   * Guide: 21-commercial
   */
  undrawnFeeBps?: number;
  /**
   * Money set aside at the start that pays the interest until it is used up. It is a pot of its own: using it does not raise the balance.
   * Use it when: Construction loans.
   * Left out: 0
   * Guide: 21-commercial
   */
  interestReserveMinorUnits?: number;
  /**
   * How days are counted. 30/360 values take 30 days for every month; the others take the real days, `ACTUAL_360` divided by 360 and the rest by 365.
   * Use it when: Always: take it from the agreement. Many business loans use `'ACTUAL_360'`.
   * Left out: `'ACTUAL_ACTUAL'`, which here means real days divided by 365, also in a leap year
   * Guide: 21-commercial
   */
  convention?: DayCountConvention;
  /**
   * How amounts are rounded (page 5).
   * Use it when: Your system rounds in another way.
   * Left out: `'ROUND_HALF_EVEN'`
   * Guide: 21-commercial
   */
  roundingMode?: RoundingMode;
  /**
   * Money taken and paid back, by month. Several in one month are added.
   * Use it when: There are any.
   * Left out: None
   * Guide: 21-commercial
   */
  draws?: FacilityEvent[];
  /**
   * Money taken and paid back, by month. Several in one month are added.
   * Use it when: There are any.
   * Left out: None
   * Guide: 21-commercial
   */
  repayments?: FacilityEvent[];
  /**
   * Splits repayments among several lenders.
   * Use it when: Senior and junior money.
   * Left out: No split
   * Guide: 21-commercial
   */
  tranches?: FacilityTranche[];
}

export interface TrancheAllocation {
  /** The part. Guide: 21-commercial */
  id: string;
  /** The part. Guide: 21-commercial */
  priority: number;
  /** What it got back this month, and what is left of its full size. Guide: 21-commercial */
  principalPaidMinorUnits: number;
  /** What it got back this month, and what is left of its full size. Guide: 21-commercial */
  endingBalanceMinorUnits: number;
}

export interface CreditFacilityPeriodRow {
  /** The month and the day its interest is due. Guide: 21-commercial */
  period: number;
  /** The month and the day its interest is due. Guide: 21-commercial */
  dueDate: string;
  /** The balance before, and what happened. Guide: 21-commercial */
  openingDrawnMinorUnits: number;
  /** The balance before, and what happened. Guide: 21-commercial */
  drawMinorUnits: number;
  /** The balance before, and what happened. Guide: 21-commercial */
  repaymentMinorUnits: number;
  /** After the repayment: what is owed, and what can still be drawn. Guide: 21-commercial */
  drawnBalanceMinorUnits: number;
  /** After the repayment: what is owed, and what can still be drawn. Guide: 21-commercial */
  undrawnBalanceMinorUnits: number;
  /** The cost of the month. Guide: 21-commercial */
  interestMinorUnits: number;
  /** The cost of the month. Guide: 21-commercial */
  undrawnFeeMinorUnits: number;
  /** Interest paid from the reserve, interest the borrower must pay, and the reserve after it. The undrawn fee is always paid in cash and is not in it. Guide: 21-commercial */
  interestFromReserveMinorUnits: number;
  /** Interest paid from the reserve, interest the borrower must pay, and the reserve after it. The undrawn fee is always paid in cash and is not in it. Guide: 21-commercial */
  cashInterestDueMinorUnits: number;
  /** Interest paid from the reserve, interest the borrower must pay, and the reserve after it. The undrawn fee is always paid in cash and is not in it. Guide: 21-commercial */
  reserveRemainingMinorUnits: number;
  /** How a repayment was split. Guide: 21-commercial */
  trancheAllocations: TrancheAllocation[];
}

export interface CreditFacilityReport {
  /** From your input. Guide: 21-commercial */
  currencyMinorUnits: number;
  /** From your input. Guide: 21-commercial */
  commitmentMinorUnits: number;
  /** Drawn, paid back, and still owed at the end. Guide: 21-commercial */
  totalDrawnMinorUnits: number;
  /** Drawn, paid back, and still owed at the end. Guide: 21-commercial */
  totalRepaidMinorUnits: number;
  /** Drawn, paid back, and still owed at the end. Guide: 21-commercial */
  endingDrawnMinorUnits: number;
  /** The cost. Guide: 21-commercial */
  totalInterestMinorUnits: number;
  /** The cost. Guide: 21-commercial */
  totalUndrawnFeesMinorUnits: number;
  /** What the reserve has paid, and what is left of it. Guide: 21-commercial */
  totalReserveUsedMinorUnits: number;
  /** What the reserve has paid, and what is left of it. Guide: 21-commercial */
  endingReserveMinorUnits: number;
  /** One line per month. Guide: 21-commercial */
  periods: CreditFacilityPeriodRow[];
}

export interface McaFactorLoanInput {
  /** The day the money is paid out. Guide: 21-commercial */
  startDate: string;
  /** The amount of the advance, before the fee. Guide: 21-commercial */
  advanceAmountMinorUnits: number;
  /** The factor times one million: 1.30 is `1_300_000`. 1.00 to 5.00. Guide: 21-commercial */
  factorRateMillionths: number;
  /** Number of payments, 1 to 1,500. Guide: 21-commercial */
  paymentCount: number;
  /** Days between payments, 1 to 365: 7 for weekly. These are calendar days, so with 1 there is a payment on Saturdays and Sundays too. Guide: 21-commercial */
  paymentFrequencyDays: number;
  /**
   * A fee kept back from the money paid out.
   * Use it when: There is one.
   * Left out: 0
   * Guide: 21-commercial
   */
  originationFeeMinorUnits?: number;
  /**
   * The part of daily card sales that is kept. Accepted, but not used: the plan has equal payments. For payments that follow sales, give the real ones to `calculateDatedApr` (page 16).
   * Use it when: Not today.
   * Left out: Nothing changes
   * Guide: 21-commercial
   */
  holdbackBps?: number | null;
  /**
   * Decimals of the currency: 0, 2 or 3. It only comes back in the result.
   * Use it when: You show amounts of several currencies.
   * Left out: 2
   * Guide: 21-commercial
   */
  currencyMinorUnits?: number | null;
  /**
   * How amounts are rounded (page 5).
   * Use it when: Your system rounds in another way.
   * Left out: `'ROUND_HALF_EVEN'`
   * Guide: 21-commercial
   */
  roundingMode?: RoundingMode;
}

export interface McaPaymentRow {
  /** The payment. Guide: 21-commercial */
  period: number;
  /** The payment. Guide: 21-commercial */
  dueDate: string;
  /** The payment. Guide: 21-commercial */
  paymentMinorUnits: number;
  /** What is still to pay. Guide: 21-commercial */
  remainingPaybackMinorUnits: number;
}

export interface McaFactorLoanReport {
  /** From your input. Guide: 21-commercial */
  currencyMinorUnits: number;
  /** From your input. Guide: 21-commercial */
  advanceAmountMinorUnits: number;
  /** What the business really gets. Guide: 21-commercial */
  netFundedMinorUnits: number;
  /** From your input. Guide: 21-commercial */
  factorRateMillionths: number;
  /** What it pays back, and that minus what it gets. Guide: 21-commercial */
  paybackAmountMinorUnits: number;
  /** What it pays back, and that minus what it gets. Guide: 21-commercial */
  financeChargeMinorUnits: number;
  /** The payment, and the last one, which takes the rounding. Guide: 21-commercial */
  regularPaymentMinorUnits: number;
  /** The payment, and the last one, which takes the rounding. Guide: 21-commercial */
  finalPaymentMinorUnits: number;
  /** The yearly rate, worked out like a TILA APR (page 16). Guide: 21-commercial */
  imputedAprPct: number;
  /** The yearly rate, worked out like a TILA APR (page 16). Guide: 21-commercial */
  imputedAprBps: number;
  /** One line per payment. Guide: 21-commercial */
  schedule: McaPaymentRow[];
}

/**
 * - `FINANCE`: Interest on the debt, plus an equal part of the asset every month. The cost falls over time.
 * - `OPERATING`: The same cost every month.
 * Guide: 21-commercial
 */
export type LeaseClassification = 'FINANCE' | 'OPERATING';
/**
 * - `END_OF_PERIOD`: The first payment is one month after the start.
 * - `BEGINNING_OF_PERIOD`: The first payment is on the first day. With a residual there is one more line at the end for it.
 * Guide: 21-commercial
 */
export type LeasePaymentTiming = 'END_OF_PERIOD' | 'BEGINNING_OF_PERIOD';

export interface LeaseScheduleInput {
  /** The first day, and the length: 1 to 360 months. Guide: 21-commercial */
  startDate: string;
  /** The first day, and the length: 1 to 360 months. Guide: 21-commercial */
  termMonths: number;
  /** The payment, the same every month. Guide: 21-commercial */
  monthlyLeasePaymentMinorUnits: number;
  /**
   * The yearly rate that turns later payments into today's value. Take the rate in the lease, or the rate the company would pay for a loan.
   * Use it when: Give one.
   * Left out: Required (refused if both are missing)
   * Guide: 21-commercial
   */
  discountRateBps?: number;
  /**
   * The yearly rate that turns later payments into today's value. Take the rate in the lease, or the rate the company would pay for a loan.
   * Use it when: Give one.
   * Left out: Required (refused if both are missing)
   * Guide: 21-commercial
   */
  discountRatePct?: number | null;
  /**
   * How the cost is spread.
   * Use it when: Under US rules most leases of offices and cars are `'OPERATING'`.
   * Left out: `'FINANCE'`
   * Guide: 21-commercial
   */
  classification?: LeaseClassification;
  /**
   * When in the month the payment is made.
   * Use it when: Rent is usually paid in advance.
   * Left out: `'END_OF_PERIOD'`
   * Guide: 21-commercial
   */
  paymentTiming?: LeasePaymentTiming;
  /**
   * Costs of making the lease, and rent paid before it began. Both raise the asset, not the debt.
   * Use it when: There are any.
   * Left out: 0
   * Guide: 21-commercial
   */
  initialDirectCostsMinorUnits?: number;
  /**
   * Costs of making the lease, and rent paid before it began. Both raise the asset, not the debt.
   * Use it when: There are any.
   * Left out: 0
   * Guide: 21-commercial
   */
  prepaidLeaseMinorUnits?: number;
  /**
   * Money from the landlord. It lowers the asset.
   * Use it when: There is any.
   * Left out: 0
   * Guide: 21-commercial
   */
  leaseIncentivesMinorUnits?: number;
  /**
   * An amount paid at the end because the company promised a value of the asset. Enter what you expect to pay, not the full promise.
   * Use it when: There is such a promise.
   * Left out: 0
   * Guide: 21-commercial
   */
  guaranteedResidualMinorUnits?: number;
  /**
   * Decimals of the currency: 0, 2 or 3. It only comes back in the result.
   * Use it when: You show amounts of several currencies.
   * Left out: 2
   * Guide: 21-commercial
   */
  currencyMinorUnits?: number | null;
  /**
   * How amounts are rounded (page 5).
   * Use it when: Your system rounds in another way.
   * Left out: `'ROUND_HALF_EVEN'`
   * Guide: 21-commercial
   */
  roundingMode?: RoundingMode;
}

export interface LeasePeriodRow {
  /** The payment. Guide: 21-commercial */
  period: number;
  /** The payment. Guide: 21-commercial */
  dueDate: string;
  /** The debt. Guide: 21-commercial */
  openingLiabilityMinorUnits: number;
  /** The payment. Guide: 21-commercial */
  leasePaymentMinorUnits: number;
  /** The debt. Guide: 21-commercial */
  interestExpenseMinorUnits: number;
  /** The debt. Guide: 21-commercial */
  liabilityReductionMinorUnits: number;
  /** The debt. Guide: 21-commercial */
  closingLiabilityMinorUnits: number;
  /** The asset. Guide: 21-commercial */
  rouAmortizationMinorUnits: number;
  /** The asset. Guide: 21-commercial */
  closingRouAssetMinorUnits: number;
  /** The cost for the profit and loss of the month. Guide: 21-commercial */
  totalLeaseExpenseMinorUnits: number;
}

export interface LeaseScheduleReport {
  /** The values used. Guide: 21-commercial */
  classification: LeaseClassification;
  /** The values used. Guide: 21-commercial */
  paymentTiming: LeasePaymentTiming;
  /** The values used. Guide: 21-commercial */
  currencyMinorUnits: number;
  /** The debt on the first day. Guide: 21-commercial */
  initialLeaseLiabilityMinorUnits: number;
  /** The asset on the first day: debt plus costs plus prepaid rent minus incentives. Guide: 21-commercial */
  initialRouAssetMinorUnits: number;
  /** The equal monthly cost of an operating lease. Guide: 21-commercial */
  straightLineMonthlyExpenseMinorUnits: number;
  /** The sums over the whole lease. Guide: 21-commercial */
  totalLeasePaymentsMinorUnits: number;
  /** The sums over the whole lease. Guide: 21-commercial */
  totalInterestExpenseMinorUnits: number;
  /** The sums over the whole lease. Guide: 21-commercial */
  totalRouAmortizationMinorUnits: number;
  /** The sums over the whole lease. Guide: 21-commercial */
  totalLeaseExpenseMinorUnits: number;
  /** One line per payment. Guide: 21-commercial */
  periods: LeasePeriodRow[];
}

/** Interest and unused fees of a business credit line. Guide: 21-commercial */
export declare function evaluateCreditFacility(input: CreditFacilityInput): CreditFacilityReport;
/** What does a cash advance with a factor rate cost as an APR? Guide: 21-commercial */
export declare function evaluateMcaFactorLoan(input: McaFactorLoanInput): McaFactorLoanReport;
/** The debt and the asset of a lease, month by month. Guide: 21-commercial */
export declare function evaluateLeaseSchedule(input: LeaseScheduleInput): LeaseScheduleReport;

export declare const BUILT_IN_FEE_CATALOG: readonly FeeRuleDefinition[];
/** The list of usual fees together with your own. Guide: 18-fee-ledger */
export declare function mergeFeeRules(overrides?: FeeRuleDefinition[]): FeeRuleDefinition[];
