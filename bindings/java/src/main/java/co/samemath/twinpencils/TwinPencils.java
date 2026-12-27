package co.samemath.twinpencils;

import java.lang.foreign.Arena;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.SegmentAllocator;
import java.lang.invoke.MethodHandle;

/**
 * Public Java 22+ API wrapping all 43 TwinPencils Core functions plus ABI metadata.
 */
public final class TwinPencils {
    private TwinPencils() {}

    public static int abiVersion() {
        try {
            return (int) NativeLib.get().abiVersion.invokeExact();
        } catch (TwinPencilsException e) {
            throw e;
        } catch (Throwable t) {
            throw new TwinPencilsException(TwinPencilsException.STATUS_ERR_ENGINE, t.getMessage());
        }
    }

    public static long maxMonetaryCents() {
        try {
            return (long) NativeLib.get().maxMonetaryCents.invokeExact();
        } catch (TwinPencilsException e) {
            throw e;
        } catch (Throwable t) {
            throw new TwinPencilsException(TwinPencilsException.STATUS_ERR_ENGINE, t.getMessage());
        }
    }

    private static String call1(MethodHandle handle, String a, String nameA) {
        NativeLib lib = NativeLib.get();
        try (Arena arena = Arena.ofConfined()) {
            NativeLib.ByteArg ba = NativeLib.encodeUtf8(arena, a, nameA);
            MemorySegment res = (MemorySegment) handle.invokeExact((SegmentAllocator) arena, ba.ptr(), ba.len());
            return NativeLib.consume(lib, res);
        } catch (TwinPencilsException e) {
            throw e;
        } catch (Throwable t) {
            throw new TwinPencilsException(TwinPencilsException.STATUS_ERR_ENGINE, t.getMessage());
        }
    }

    private static String call2(MethodHandle handle, String a, String nameA, String b, String nameB) {
        NativeLib lib = NativeLib.get();
        try (Arena arena = Arena.ofConfined()) {
            NativeLib.ByteArg ba = NativeLib.encodeUtf8(arena, a, nameA);
            NativeLib.ByteArg bb = NativeLib.encodeUtf8(arena, b, nameB);
            MemorySegment res = (MemorySegment) handle.invokeExact(
                    (SegmentAllocator) arena, ba.ptr(), ba.len(), bb.ptr(), bb.len());
            return NativeLib.consume(lib, res);
        } catch (TwinPencilsException e) {
            throw e;
        } catch (Throwable t) {
            throw new TwinPencilsException(TwinPencilsException.STATUS_ERR_ENGINE, t.getMessage());
        }
    }

    private static String call3(MethodHandle handle, String a, String nameA, String b, String nameB, String c, String nameC) {
        NativeLib lib = NativeLib.get();
        try (Arena arena = Arena.ofConfined()) {
            NativeLib.ByteArg ba = NativeLib.encodeUtf8(arena, a, nameA);
            NativeLib.ByteArg bb = NativeLib.encodeUtf8(arena, b, nameB);
            NativeLib.ByteArg bc = NativeLib.encodeUtf8(arena, c, nameC);
            MemorySegment res = (MemorySegment) handle.invokeExact(
                    (SegmentAllocator) arena, ba.ptr(), ba.len(), bb.ptr(), bb.len(), bc.ptr(), bc.len());
            return NativeLib.consume(lib, res);
        } catch (TwinPencilsException e) {
            throw e;
        } catch (Throwable t) {
            throw new TwinPencilsException(TwinPencilsException.STATUS_ERR_ENGINE, t.getMessage());
        }
    }

    // 1. Version, Fixed Monthly Contract & General Schedule (3)

    public static String coreVersion() {
        NativeLib lib = NativeLib.get();
        try (Arena arena = Arena.ofConfined()) {
            MemorySegment res = (MemorySegment) lib.coreVersion.invokeExact((SegmentAllocator) arena);
            return NativeLib.consume(lib, res);
        } catch (TwinPencilsException e) {
            throw e;
        } catch (Throwable t) {
            throw new TwinPencilsException(TwinPencilsException.STATUS_ERR_ENGINE, t.getMessage());
        }
    }

    public static String calculateFixedMonthlyJson(String requestJson) {
        return call1(NativeLib.get().calculateFixedMonthlyJson, requestJson, "request");
    }

    public static String calculateLoanScheduleJson(
            String startDate,
            long principalCents,
            long annualRateBps,
            int termMonths,
            Double annualRatePct) {
        NativeLib lib = NativeLib.get();
        try (Arena arena = Arena.ofConfined()) {
            NativeLib.ByteArg sd = NativeLib.encodeUtf8(arena, startDate, "start_date");
            byte hasPct = annualRatePct != null ? (byte) 1 : (byte) 0;
            double pct = annualRatePct != null ? annualRatePct : 0.0;
            MemorySegment res = (MemorySegment) lib.calculateLoanScheduleJson.invokeExact(
                    (SegmentAllocator) arena, sd.ptr(), sd.len(), principalCents, annualRateBps, termMonths, hasPct, pct);
            return NativeLib.consume(lib, res);
        } catch (TwinPencilsException e) {
            throw e;
        } catch (Throwable t) {
            throw new TwinPencilsException(TwinPencilsException.STATUS_ERR_ENGINE, t.getMessage());
        }
    }

    // 2. Transaction Log Conformance (1)

    public static String validateTransactionLogJson(String logJson, String catalogJson) {
        return call2(NativeLib.get().validateTransactionLogJson, logJson, "log", catalogJson, "catalog");
    }

    // 3. Verification & Difference Explanation (4)

    public static String verifyLoanJson(String caseJson, String asOf) {
        return call2(NativeLib.get().verifyLoanJson, caseJson, "case", asOf, "as_of");
    }

    public static String verifyPortfolioJson(String casesJson, String asOf) {
        return call2(NativeLib.get().verifyPortfolioJson, casesJson, "cases", asOf, "as_of");
    }

    public static String explainLoanDifferencesJson(String caseJson, String asOf) {
        return call2(NativeLib.get().explainLoanDifferencesJson, caseJson, "case", asOf, "as_of");
    }

    public static String explainPortfolioDifferencesJson(String casesJson, String asOf) {
        return call2(NativeLib.get().explainPortfolioDifferencesJson, casesJson, "cases", asOf, "as_of");
    }

    // 4. Fee Ledger Replay & Comparison (2)

    public static String replayFeeLedgerJson(String inputJson) {
        return call1(NativeLib.get().replayFeeLedgerJson, inputJson, "input");
    }

    public static String compareFeeLedgerJson(String resultJson, String statementJson) {
        return call2(NativeLib.get().compareFeeLedgerJson, resultJson, "result", statementJson, "statement");
    }

    // 5. Day-Count Calendars & Payoff Quotes (3)

    public static String compareCalendarsJson(
            String startDate,
            String endDate,
            long principalCents,
            long annualRateBps,
            String roundingMode,
            Double annualRatePct) {
        NativeLib lib = NativeLib.get();
        try (Arena arena = Arena.ofConfined()) {
            NativeLib.ByteArg sd = NativeLib.encodeUtf8(arena, startDate, "start_date");
            NativeLib.ByteArg ed = NativeLib.encodeUtf8(arena, endDate, "end_date");
            NativeLib.ByteArg rm = NativeLib.encodeUtf8(arena, NativeLib.jsonQuote(roundingMode), "rounding_mode");
            byte hasPct = annualRatePct != null ? (byte) 1 : (byte) 0;
            double pct = annualRatePct != null ? annualRatePct : 0.0;
            MemorySegment res = (MemorySegment) lib.compareCalendarsJson.invokeExact(
                    (SegmentAllocator) arena, sd.ptr(), sd.len(), ed.ptr(), ed.len(),
                    principalCents, annualRateBps, rm.ptr(), rm.len(), hasPct, pct);
            return NativeLib.consume(lib, res);
        } catch (TwinPencilsException e) {
            throw e;
        } catch (Throwable t) {
            throw new TwinPencilsException(TwinPencilsException.STATUS_ERR_ENGINE, t.getMessage());
        }
    }

    public static String checkCalendarAdditivityJson(String startDate, String midDate, String endDate) {
        return call3(NativeLib.get().checkCalendarAdditivityJson,
                startDate, "start_date", midDate, "mid_date", endDate, "end_date");
    }

    public static String calculatePayoffQuoteJson(
            long principalCents,
            long annualRateBps,
            String lastPaymentDate,
            String payoffDate,
            String convention,
            String roundingMode,
            long unpaidFeesCents,
            Double annualRatePct) {
        NativeLib lib = NativeLib.get();
        try (Arena arena = Arena.ofConfined()) {
            NativeLib.ByteArg lp = NativeLib.encodeUtf8(arena, lastPaymentDate, "last_payment_date");
            NativeLib.ByteArg po = NativeLib.encodeUtf8(arena, payoffDate, "payoff_date");
            NativeLib.ByteArg cv = NativeLib.encodeUtf8(arena, NativeLib.jsonQuote(convention), "convention");
            NativeLib.ByteArg rm = NativeLib.encodeUtf8(arena, NativeLib.jsonQuote(roundingMode), "rounding_mode");
            byte hasPct = annualRatePct != null ? (byte) 1 : (byte) 0;
            double pct = annualRatePct != null ? annualRatePct : 0.0;
            MemorySegment res = (MemorySegment) lib.calculatePayoffQuoteJson.invokeExact(
                    (SegmentAllocator) arena, principalCents, annualRateBps,
                    lp.ptr(), lp.len(), po.ptr(), po.len(),
                    cv.ptr(), cv.len(), rm.ptr(), rm.len(),
                    unpaidFeesCents, hasPct, pct);
            return NativeLib.consume(lib, res);
        } catch (TwinPencilsException e) {
            throw e;
        } catch (Throwable t) {
            throw new TwinPencilsException(TwinPencilsException.STATUS_ERR_ENGINE, t.getMessage());
        }
    }

    // 6. Rounding Matrix, Lifecycle & Forensics (3)

    public static String compareRoundingModesJson(String inputDecimal, int decimals) {
        NativeLib lib = NativeLib.get();
        try (Arena arena = Arena.ofConfined()) {
            NativeLib.ByteArg dec = NativeLib.encodeUtf8(arena, inputDecimal, "input_decimal");
            MemorySegment res = (MemorySegment) lib.compareRoundingModesJson.invokeExact(
                    (SegmentAllocator) arena, dec.ptr(), dec.len(), decimals);
            return NativeLib.consume(lib, res);
        } catch (TwinPencilsException e) {
            throw e;
        } catch (Throwable t) {
            throw new TwinPencilsException(TwinPencilsException.STATUS_ERR_ENGINE, t.getMessage());
        }
    }

    public static String simulateRoundingLifecycleJson(String inputJson) {
        return call1(NativeLib.get().simulateRoundingLifecycleJson, inputJson, "input");
    }

    public static String inferRoundingPolicyJson(
            long principalCents,
            long annualRateBps,
            int termMonths,
            String observedInterestJson,
            Double annualRatePct,
            Long contractPaymentCents) {
        NativeLib lib = NativeLib.get();
        try (Arena arena = Arena.ofConfined()) {
            NativeLib.ByteArg obs = NativeLib.encodeUtf8(arena, observedInterestJson, "observed_interest_json");
            byte hasPct = annualRatePct != null ? (byte) 1 : (byte) 0;
            double pct = annualRatePct != null ? annualRatePct : 0.0;
            byte hasCp = contractPaymentCents != null ? (byte) 1 : (byte) 0;
            long cp = contractPaymentCents != null ? contractPaymentCents : 0L;
            MemorySegment res = (MemorySegment) lib.inferRoundingPolicyJson.invokeExact(
                    (SegmentAllocator) arena, principalCents, annualRateBps, termMonths,
                    obs.ptr(), obs.len(), hasPct, pct, hasCp, cp);
            return NativeLib.consume(lib, res);
        } catch (TwinPencilsException e) {
            throw e;
        } catch (Throwable t) {
            throw new TwinPencilsException(TwinPencilsException.STATUS_ERR_ENGINE, t.getMessage());
        }
    }

    // 7. Payment Timing & Forensics (2)

    public static String evaluatePaymentTimingJson(String inputJson) {
        return call1(NativeLib.get().evaluatePaymentTimingJson, inputJson, "input");
    }

    public static String inferPaymentTimingJson(String inputJson, long observedInterestCents) {
        NativeLib lib = NativeLib.get();
        try (Arena arena = Arena.ofConfined()) {
            NativeLib.ByteArg in = NativeLib.encodeUtf8(arena, inputJson, "input");
            MemorySegment res = (MemorySegment) lib.inferPaymentTimingJson.invokeExact(
                    (SegmentAllocator) arena, in.ptr(), in.len(), observedInterestCents);
            return NativeLib.consume(lib, res);
        } catch (TwinPencilsException e) {
            throw e;
        } catch (Throwable t) {
            throw new TwinPencilsException(TwinPencilsException.STATUS_ERR_ENGINE, t.getMessage());
        }
    }

    // 8. DSI Replay & 3-View Re-Amortization (2)

    public static String replayDsiLoanJson(String inputJson) {
        return call1(NativeLib.get().replayDsiLoanJson, inputJson, "input");
    }

    public static String evaluateDsiThreeViewJson(String inputJson) {
        return call1(NativeLib.get().evaluateDsiThreeViewJson, inputJson, "input");
    }

    // 9. Servicing, Certification & Analytics (9)

    public static String evaluateServicingLoanJson(String inputJson) {
        return call1(NativeLib.get().evaluateServicingLoanJson, inputJson, "input");
    }

    public static String certifyServicingLoanJson(String inputJson) {
        return call1(NativeLib.get().certifyServicingLoanJson, inputJson, "input");
    }

    public static String generatePayoffScheduleJson(String inputJson, String fromDate, String throughDate) {
        return call3(NativeLib.get().generatePayoffScheduleJson,
                inputJson, "input", fromDate, "from_date", throughDate, "through_date");
    }

    public static String evaluateServicingPortfolioJson(String inputsJson, String optionsJson) {
        return call2(NativeLib.get().evaluateServicingPortfolioJson,
                inputsJson, "inputs", optionsJson, "options");
    }

    public static String compareInterestMethodsJson(String inputJson) {
        return call1(NativeLib.get().compareInterestMethodsJson, inputJson, "input");
    }

    public static String monthEndTotalsJson(String inputJson) {
        return call1(NativeLib.get().monthEndTotalsJson, inputJson, "input");
    }

    public static String monthEndPortfolioTotalsJson(String inputJson) {
        return call1(NativeLib.get().monthEndPortfolioTotalsJson, inputJson, "input");
    }

    public static String splitBetweenOwnersJson(String inputJson) {
        return call1(NativeLib.get().splitBetweenOwnersJson, inputJson, "input");
    }

    public static String findModificationTermsJson(String inputJson) {
        return call1(NativeLib.get().findModificationTermsJson, inputJson, "input");
    }

    // 9b. Closed-End Extensions (3)

    public static String calculateDatedAprJson(String inputJson) {
        return call1(NativeLib.get().calculateDatedAprJson, inputJson, "input");
    }

    public static String calculatePeriodInterestJson(String inputJson) {
        return call1(NativeLib.get().calculatePeriodInterestJson, inputJson, "input");
    }

    public static String calculatePrecomputedRebateJson(String inputJson) {
        return call1(NativeLib.get().calculatePrecomputedRebateJson, inputJson, "input");
    }

    // 9c. Mortgage Servicing (5)

    public static String analyzeRespaEscrowJson(String inputJson) {
        return call1(NativeLib.get().analyzeRespaEscrowJson, inputJson, "input");
    }

    public static String evaluatePmiScheduleJson(String inputJson) {
        return call1(NativeLib.get().evaluatePmiScheduleJson, inputJson, "input");
    }

    public static String evaluateArmScheduleJson(String inputJson) {
        return call1(NativeLib.get().evaluateArmScheduleJson, inputJson, "input");
    }

    public static String evaluateBuydownScheduleJson(String inputJson) {
        return call1(NativeLib.get().evaluateBuydownScheduleJson, inputJson, "input");
    }

    public static String certifyMortgageServicingJson(String inputJson) {
        return call1(NativeLib.get().certifyMortgageServicingJson, inputJson, "input");
    }

    // 9d. Revolving Credit, Credit Cards & HELOCs (3)

    public static String evaluateRevolvingCycleJson(String inputJson) {
        return call1(NativeLib.get().evaluateRevolvingCycleJson, inputJson, "input");
    }

    public static String evaluateHelocScheduleJson(String inputJson) {
        return call1(NativeLib.get().evaluateHelocScheduleJson, inputJson, "input");
    }

    public static String certifyRevolvingAccountJson(String inputJson) {
        return call1(NativeLib.get().certifyRevolvingAccountJson, inputJson, "input");
    }

    // 9e. Commercial Credit Facilities, MCA & ASC 842 / IFRS 16 Leasing (3)

    public static String evaluateCreditFacilityJson(String inputJson) {
        return call1(NativeLib.get().evaluateCreditFacilityJson, inputJson, "input");
    }

    public static String evaluateMcaFactorLoanJson(String inputJson) {
        return call1(NativeLib.get().evaluateMcaFactorLoanJson, inputJson, "input");
    }

    public static String evaluateLeaseScheduleJson(String inputJson) {
        return call1(NativeLib.get().evaluateLeaseScheduleJson, inputJson, "input");
    }
}
