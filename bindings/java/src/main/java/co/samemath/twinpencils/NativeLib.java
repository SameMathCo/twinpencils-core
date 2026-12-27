package co.samemath.twinpencils;

import java.lang.foreign.Arena;
import java.lang.foreign.FunctionDescriptor;
import java.lang.foreign.Linker;
import java.lang.foreign.MemoryLayout;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.StructLayout;
import java.lang.foreign.SymbolLookup;
import java.lang.foreign.ValueLayout;
import java.lang.invoke.MethodHandle;
import java.lang.invoke.VarHandle;
import java.nio.charset.StandardCharsets;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;

/**
 * Thread-safe lazy loader and FFM downcall bindings for {@code libtwinpencils_ffi} (ABI v1).
 */
final class NativeLib {
    static final int EXPECTED_ABI_VERSION = 1;

    static final StructLayout RESULT_LAYOUT = MemoryLayout.structLayout(
            ValueLayout.JAVA_INT.withName("status"),
            MemoryLayout.paddingLayout(4),
            ValueLayout.ADDRESS.withName("data"),
            ValueLayout.JAVA_LONG.withName("data_len"),
            ValueLayout.ADDRESS.withName("error"),
            ValueLayout.JAVA_LONG.withName("error_len")
    );

    private static final VarHandle VH_STATUS = RESULT_LAYOUT.varHandle(MemoryLayout.PathElement.groupElement("status"));
    private static final VarHandle VH_DATA = RESULT_LAYOUT.varHandle(MemoryLayout.PathElement.groupElement("data"));
    private static final VarHandle VH_DATA_LEN = RESULT_LAYOUT.varHandle(MemoryLayout.PathElement.groupElement("data_len"));
    private static final VarHandle VH_ERROR = RESULT_LAYOUT.varHandle(MemoryLayout.PathElement.groupElement("error"));
    private static final VarHandle VH_ERROR_LEN = RESULT_LAYOUT.varHandle(MemoryLayout.PathElement.groupElement("error_len"));

    private static final Linker LINKER = Linker.nativeLinker();
    private static final Arena LIB_ARENA = Arena.ofShared();
    private static volatile NativeLib INSTANCE;

    final MethodHandle abiVersion;
    final MethodHandle maxMonetaryCents;
    final MethodHandle resultFree;

    final MethodHandle coreVersion;
    final MethodHandle calculateFixedMonthlyJson;
    final MethodHandle calculateLoanScheduleJson;
    final MethodHandle validateTransactionLogJson;
    final MethodHandle verifyLoanJson;
    final MethodHandle verifyPortfolioJson;
    final MethodHandle explainLoanDifferencesJson;
    final MethodHandle explainPortfolioDifferencesJson;
    final MethodHandle replayFeeLedgerJson;
    final MethodHandle compareFeeLedgerJson;
    final MethodHandle compareCalendarsJson;
    final MethodHandle checkCalendarAdditivityJson;
    final MethodHandle calculatePayoffQuoteJson;
    final MethodHandle compareRoundingModesJson;
    final MethodHandle simulateRoundingLifecycleJson;
    final MethodHandle inferRoundingPolicyJson;
    final MethodHandle evaluatePaymentTimingJson;
    final MethodHandle inferPaymentTimingJson;
    final MethodHandle replayDsiLoanJson;
    final MethodHandle evaluateDsiThreeViewJson;
    final MethodHandle evaluateServicingLoanJson;
    final MethodHandle certifyServicingLoanJson;
    final MethodHandle generatePayoffScheduleJson;
    final MethodHandle evaluateServicingPortfolioJson;
    final MethodHandle compareInterestMethodsJson;
    final MethodHandle monthEndTotalsJson;
    final MethodHandle monthEndPortfolioTotalsJson;
    final MethodHandle splitBetweenOwnersJson;
    final MethodHandle findModificationTermsJson;
    final MethodHandle calculateDatedAprJson;
    final MethodHandle calculatePeriodInterestJson;
    final MethodHandle calculatePrecomputedRebateJson;
    final MethodHandle analyzeRespaEscrowJson;
    final MethodHandle evaluatePmiScheduleJson;
    final MethodHandle evaluateArmScheduleJson;
    final MethodHandle evaluateBuydownScheduleJson;
    final MethodHandle certifyMortgageServicingJson;
    final MethodHandle evaluateRevolvingCycleJson;
    final MethodHandle evaluateHelocScheduleJson;
    final MethodHandle certifyRevolvingAccountJson;
    final MethodHandle evaluateCreditFacilityJson;
    final MethodHandle evaluateMcaFactorLoanJson;
    final MethodHandle evaluateLeaseScheduleJson;

    private NativeLib(SymbolLookup lookup) {
        abiVersion = downcall(lookup, "twinpencils_abi_version",
                FunctionDescriptor.of(ValueLayout.JAVA_INT));
        maxMonetaryCents = downcall(lookup, "twinpencils_max_monetary_cents",
                FunctionDescriptor.of(ValueLayout.JAVA_LONG));
        resultFree = downcall(lookup, "twinpencils_result_free",
                FunctionDescriptor.ofVoid(RESULT_LAYOUT));

        coreVersion = downcall(lookup, "twinpencils_core_version",
                FunctionDescriptor.of(RESULT_LAYOUT));
        calculateFixedMonthlyJson = bytes1(lookup, "twinpencils_calculate_fixed_monthly_json");
        calculateLoanScheduleJson = downcall(lookup, "twinpencils_calculate_loan_schedule_json",
                FunctionDescriptor.of(RESULT_LAYOUT,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                        ValueLayout.JAVA_LONG, ValueLayout.JAVA_LONG, ValueLayout.JAVA_INT,
                        ValueLayout.JAVA_BYTE, ValueLayout.JAVA_DOUBLE));

        validateTransactionLogJson = bytes2(lookup, "twinpencils_validate_transaction_log_json");
        verifyLoanJson = bytes2(lookup, "twinpencils_verify_loan_json");
        verifyPortfolioJson = bytes2(lookup, "twinpencils_verify_portfolio_json");
        explainLoanDifferencesJson = bytes2(lookup, "twinpencils_explain_loan_differences_json");
        explainPortfolioDifferencesJson = bytes2(lookup, "twinpencils_explain_portfolio_differences_json");

        replayFeeLedgerJson = bytes1(lookup, "twinpencils_replay_fee_ledger_json");
        compareFeeLedgerJson = bytes2(lookup, "twinpencils_compare_fee_ledger_json");

        compareCalendarsJson = downcall(lookup, "twinpencils_compare_calendars_json",
                FunctionDescriptor.of(RESULT_LAYOUT,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                        ValueLayout.JAVA_LONG, ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                        ValueLayout.JAVA_BYTE, ValueLayout.JAVA_DOUBLE));
        checkCalendarAdditivityJson = downcall(lookup, "twinpencils_check_calendar_additivity_json",
                FunctionDescriptor.of(RESULT_LAYOUT,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG));
        calculatePayoffQuoteJson = downcall(lookup, "twinpencils_calculate_payoff_quote_json",
                FunctionDescriptor.of(RESULT_LAYOUT,
                        ValueLayout.JAVA_LONG, ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                        ValueLayout.JAVA_LONG,
                        ValueLayout.JAVA_BYTE, ValueLayout.JAVA_DOUBLE));

        compareRoundingModesJson = downcall(lookup, "twinpencils_compare_rounding_modes_json",
                FunctionDescriptor.of(RESULT_LAYOUT,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG, ValueLayout.JAVA_INT));
        simulateRoundingLifecycleJson = bytes1(lookup, "twinpencils_simulate_rounding_lifecycle_json");
        inferRoundingPolicyJson = downcall(lookup, "twinpencils_infer_rounding_policy_json",
                FunctionDescriptor.of(RESULT_LAYOUT,
                        ValueLayout.JAVA_LONG, ValueLayout.JAVA_LONG, ValueLayout.JAVA_INT,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                        ValueLayout.JAVA_BYTE, ValueLayout.JAVA_DOUBLE,
                        ValueLayout.JAVA_BYTE, ValueLayout.JAVA_LONG));

        evaluatePaymentTimingJson = bytes1(lookup, "twinpencils_evaluate_payment_timing_json");
        inferPaymentTimingJson = downcall(lookup, "twinpencils_infer_payment_timing_json",
                FunctionDescriptor.of(RESULT_LAYOUT,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG, ValueLayout.JAVA_LONG));

        replayDsiLoanJson = bytes1(lookup, "twinpencils_replay_dsi_loan_json");
        evaluateDsiThreeViewJson = bytes1(lookup, "twinpencils_evaluate_dsi_three_view_json");

        evaluateServicingLoanJson = bytes1(lookup, "twinpencils_evaluate_servicing_loan_json");
        certifyServicingLoanJson = bytes1(lookup, "twinpencils_certify_servicing_loan_json");
        generatePayoffScheduleJson = downcall(lookup, "twinpencils_generate_payoff_schedule_json",
                FunctionDescriptor.of(RESULT_LAYOUT,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG));
        evaluateServicingPortfolioJson = bytes2(lookup, "twinpencils_evaluate_servicing_portfolio_json");
        compareInterestMethodsJson = bytes1(lookup, "twinpencils_compare_interest_methods_json");
        monthEndTotalsJson = bytes1(lookup, "twinpencils_month_end_totals_json");
        monthEndPortfolioTotalsJson = bytes1(lookup, "twinpencils_month_end_portfolio_totals_json");
        splitBetweenOwnersJson = bytes1(lookup, "twinpencils_split_between_owners_json");
        findModificationTermsJson = bytes1(lookup, "twinpencils_find_modification_terms_json");
        calculateDatedAprJson = bytes1(lookup, "twinpencils_calculate_dated_apr_json");
        calculatePeriodInterestJson = bytes1(lookup, "twinpencils_calculate_period_interest_json");
        calculatePrecomputedRebateJson = bytes1(lookup, "twinpencils_calculate_precomputed_rebate_json");
        analyzeRespaEscrowJson = bytes1(lookup, "twinpencils_analyze_respa_escrow_json");
        evaluatePmiScheduleJson = bytes1(lookup, "twinpencils_evaluate_pmi_schedule_json");
        evaluateArmScheduleJson = bytes1(lookup, "twinpencils_evaluate_arm_schedule_json");
        evaluateBuydownScheduleJson = bytes1(lookup, "twinpencils_evaluate_buydown_schedule_json");
        certifyMortgageServicingJson = bytes1(lookup, "twinpencils_certify_mortgage_servicing_json");
        evaluateRevolvingCycleJson = bytes1(lookup, "twinpencils_evaluate_revolving_cycle_json");
        evaluateHelocScheduleJson = bytes1(lookup, "twinpencils_evaluate_heloc_schedule_json");
        certifyRevolvingAccountJson = bytes1(lookup, "twinpencils_certify_revolving_account_json");
        evaluateCreditFacilityJson = bytes1(lookup, "twinpencils_evaluate_credit_facility_json");
        evaluateMcaFactorLoanJson = bytes1(lookup, "twinpencils_evaluate_mca_factor_loan_json");
        evaluateLeaseScheduleJson = bytes1(lookup, "twinpencils_evaluate_lease_schedule_json");
    }

    private static MethodHandle downcall(SymbolLookup lookup, String name, FunctionDescriptor desc) {
        MemorySegment addr = lookup.find(name)
                .orElseThrow(() -> new TwinPencilsException(
                        TwinPencilsException.STATUS_ERR_ENGINE,
                        "Missing symbol in libtwinpencils_ffi: " + name));
        return LINKER.downcallHandle(addr, desc);
    }

    private static MethodHandle bytes1(SymbolLookup lookup, String name) {
        return downcall(lookup, name,
                FunctionDescriptor.of(RESULT_LAYOUT, ValueLayout.ADDRESS, ValueLayout.JAVA_LONG));
    }

    private static MethodHandle bytes2(SymbolLookup lookup, String name) {
        return downcall(lookup, name,
                FunctionDescriptor.of(RESULT_LAYOUT,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG,
                        ValueLayout.ADDRESS, ValueLayout.JAVA_LONG));
    }

    static NativeLib get() {
        NativeLib inst = INSTANCE;
        if (inst != null) {
            return inst;
        }
        synchronized (NativeLib.class) {
            if (INSTANCE != null) {
                return INSTANCE;
            }
            SymbolLookup lookup = loadLookup();
            NativeLib loaded = new NativeLib(lookup);
            try {
                int abi = (int) loaded.abiVersion.invokeExact();
                if (abi != EXPECTED_ABI_VERSION) {
                    throw new TwinPencilsException(
                            TwinPencilsException.STATUS_ERR_ENGINE,
                            "Incompatible twinpencils-ffi ABI version " + abi + "; expected " + EXPECTED_ABI_VERSION);
                }
            } catch (TwinPencilsException e) {
                throw e;
            } catch (Throwable t) {
                throw new TwinPencilsException(TwinPencilsException.STATUS_ERR_ENGINE,
                        "Failed to verify ABI version: " + t.getMessage());
            }
            INSTANCE = loaded;
            return loaded;
        }
    }

    private static SymbolLookup loadLookup() {
        List<String> candidates = new ArrayList<>();
        String envPath = System.getenv("TWINPENCILS_LIB_PATH");
        if (envPath != null && !envPath.isEmpty()) {
            candidates.add(envPath);
        } else {
            String os = System.getProperty("os.name", "").toLowerCase();
            if (os.contains("mac")) {
                candidates.add("libtwinpencils_ffi.dylib");
            } else if (os.contains("win")) {
                candidates.add("twinpencils_ffi.dll");
            } else {
                candidates.add("libtwinpencils_ffi.so.1");
                candidates.add("libtwinpencils_ffi.so");
            }
        }
        Throwable last = null;
        for (String candidate : candidates) {
            try {
                if (candidate.contains("/") || candidate.contains("\\")) {
                    return SymbolLookup.libraryLookup(Path.of(candidate), LIB_ARENA);
                }
                return SymbolLookup.libraryLookup(candidate, LIB_ARENA);
            } catch (Throwable t) {
                last = t;
            }
        }
        throw new TwinPencilsException(
                TwinPencilsException.STATUS_ERR_ENGINE,
                "Failed to load libtwinpencils_ffi. Set TWINPENCILS_LIB_PATH. Last error: " + last);
    }

    record ByteArg(MemorySegment ptr, long len) {}

    static ByteArg encodeUtf8(Arena arena, String value, String name) {
        if (value == null || value.isEmpty()) {
            return new ByteArg(MemorySegment.NULL, 0L);
        }
        byte[] bytes = value.getBytes(StandardCharsets.UTF_8);
        for (byte b : bytes) {
            if (b == 0) {
                throw new TwinPencilsException(
                        TwinPencilsException.STATUS_ERR_INVALID_UTF8,
                        "Embedded NUL byte is not allowed in `" + name + "`");
            }
        }
        MemorySegment seg = arena.allocate(bytes.length, 1);
        MemorySegment.copy(bytes, 0, seg, ValueLayout.JAVA_BYTE, 0, bytes.length);
        return new ByteArg(seg, bytes.length);
    }

    static String jsonQuote(String raw) {
        if (raw == null) {
            return "null";
        }
        StringBuilder sb = new StringBuilder(raw.length() + 2);
        sb.append('"');
        for (int i = 0; i < raw.length(); i++) {
            char c = raw.charAt(i);
            switch (c) {
                case '"' -> sb.append("\\\"");
                case '\\' -> sb.append("\\\\");
                case '\b' -> sb.append("\\b");
                case '\f' -> sb.append("\\f");
                case '\n' -> sb.append("\\n");
                case '\r' -> sb.append("\\r");
                case '\t' -> sb.append("\\t");
                default -> {
                    if (c < 0x20) {
                        sb.append(String.format("\\u%04x", (int) c));
                    } else {
                        sb.append(c);
                    }
                }
            }
        }
        sb.append('"');
        return sb.toString();
    }

    static String consume(NativeLib lib, MemorySegment res) {
        try {
            int status = (int) VH_STATUS.get(res, 0L);
            if (status == TwinPencilsException.STATUS_OK) {
                MemorySegment dataPtr = (MemorySegment) VH_DATA.get(res, 0L);
                long dataLen = (long) VH_DATA_LEN.get(res, 0L);
                if (dataPtr.equals(MemorySegment.NULL) || dataLen == 0L) {
                    return "";
                }
                byte[] out = dataPtr.reinterpret(dataLen).toArray(ValueLayout.JAVA_BYTE);
                return new String(out, StandardCharsets.UTF_8);
            }
            MemorySegment errPtr = (MemorySegment) VH_ERROR.get(res, 0L);
            long errLen = (long) VH_ERROR_LEN.get(res, 0L);
            String msg;
            if (!errPtr.equals(MemorySegment.NULL) && errLen > 0L) {
                byte[] out = errPtr.reinterpret(errLen).toArray(ValueLayout.JAVA_BYTE);
                msg = new String(out, StandardCharsets.UTF_8);
            } else {
                msg = "TwinPencils FFI error (status=" + status + ")";
            }
            throw new TwinPencilsException(status, msg);
        } finally {
            try {
                lib.resultFree.invokeExact(res);
            } catch (Throwable ignored) {
                // Best-effort cleanup
            }
        }
    }
}
