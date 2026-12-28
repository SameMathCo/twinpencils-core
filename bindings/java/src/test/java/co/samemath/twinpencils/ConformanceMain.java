package co.samemath.twinpencils;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.concurrent.Callable;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.stream.Stream;

/**
 * Zero-dependency conformance runner executed directly via {@code javac} / {@code java}
 * (avoids Maven Central HTTP 429 rate-limits in CI while testing the exact main classes).
 */
public final class ConformanceMain {
    private static final Path REPO_ROOT = Path.of("").toAbsolutePath().normalize();

    public static void main(String[] args) throws Exception {
        Path root = Files.isDirectory(REPO_ROOT.resolve("reference-data/installments/v1"))
                ? REPO_ROOT
                : REPO_ROOT.resolve("../..").normalize();

        testMetadata();
        testAll30Installments(root);
        testAll21FixedMonthly(root);
        testAllRemainingCoreApis();
        testNegativeGuards();
        testConcurrency();
        System.out.println("PASS java-ffm: metadata + 30 installments + 21 fixed-monthly + 40 APIs + guards + 8x20 concurrency");
    }

    private static void testMetadata() {
        assertEq(1, TwinPencils.abiVersion(), "abiVersion");
        assertTrue(TwinPencils.maxMonetaryCents() > 0, "maxMonetaryCents > 0");
        String ver = TwinPencils.coreVersion();
        assertTrue(ver.contains("twinpencils-core 0.21.0"), "coreVersion: " + ver);
        assertTrue(ver.contains("Rust/FFI"), "coreVersion Rust/FFI: " + ver);
    }

    private static void testAll30Installments(Path root) throws Exception {
        String rules = Files.readString(root.resolve("products/fixed-installment/v1/rules.json"));
        Path inputsDir = root.resolve("reference-data/installments/v1/inputs");
        Path expectedDir = root.resolve("reference-data/installments/v1/expected");
        List<Path> files;
        try (Stream<Path> s = Files.list(inputsDir)) {
            files = s.filter(p -> p.toString().endsWith(".json")).sorted().toList();
        }
        assertEq(30, files.size(), "installment fixture count");
        for (Path inputPath : files) {
            String log = Files.readString(inputPath);
            String expected = Files.readString(expectedDir.resolve(inputPath.getFileName()));
            String actual = TwinPencils.validateTransactionLogJson(log, rules);
            if (!jsonEqual(parseJson(expected), parseJson(actual))) {
                throw new AssertionError("mismatch on " + inputPath.getFileName() + "\ngot:  " + actual + "\nwant: " + expected);
            }
        }
    }

    @SuppressWarnings("unchecked")
    private static void testAll21FixedMonthly(Path root) throws Exception {
        List<Map<String, Object>> all = new ArrayList<>();
        for (String name : List.of("examples.json", "errors.json")) {
            List<Object> arr = (List<Object>) parseJson(
                    Files.readString(root.resolve("contracts/fixed-monthly/v1/" + name)));
            for (Object item : arr) {
                all.add((Map<String, Object>) item);
            }
        }
        assertEq(21, all.size(), "fixed-monthly vector count");
        for (Map<String, Object> tc : all) {
            String actual = TwinPencils.calculateFixedMonthlyJson(toJson(tc.get("input")));
            if (!jsonEqual(tc.get("expected"), parseJson(actual))) {
                throw new AssertionError("mismatch on " + tc.get("name") + "\ngot:  " + actual);
            }
        }
    }

    @SuppressWarnings("unchecked")
    private static void testAllRemainingCoreApis() {
        Map<String, Object> sched = (Map<String, Object>) parseJson(
                TwinPencils.calculateLoanScheduleJson("2025-01-01", 1_200_000, 1_200, 12, null));
        assertEq(106_619L, ((Number) sched.get("regularPaymentCents")).longValue(), "regularPaymentCents");

        String vcase = "{\"loan\":{\"id\":\"java-verify-1\",\"loanAmount\":10000.0,\"annualInterestRate\":0.12,\"term\":12,\"startDate\":\"2025-01-01\",\"payments\":[]},\"reported\":{}}";
        String vport = "[" + vcase + "]";
        parseJson(TwinPencils.verifyLoanJson(vcase, "2025-02-01"));
        parseJson(TwinPencils.verifyPortfolioJson(vport, "2025-02-01"));
        parseJson(TwinPencils.explainLoanDifferencesJson(vcase, "2025-02-01"));
        parseJson(TwinPencils.explainPortfolioDifferencesJson(vport, "2025-02-01"));

        String flIn = "{\"version\":\"fee-ledger.v1\",\"loanId\":\"java-fl-1\",\"asOf\":\"2025-03-01\",\"contract\":{\"startDate\":\"2025-01-01\",\"principalCents\":100000,\"annualRateBps\":1200,\"termMonths\":3,\"waterfall\":\"FEES_INTEREST_PRINCIPAL\",\"feeRules\":[]},\"events\":[]}";
        String flRes = TwinPencils.replayFeeLedgerJson(flIn);
        parseJson(TwinPencils.compareFeeLedgerJson(flRes, null));

        parseJson(TwinPencils.compareCalendarsJson("2025-01-01", "2025-02-01", 1_000_000, 1_200, "ROUND_HALF_UP", null));
        parseJson(TwinPencils.checkCalendarAdditivityJson("2025-01-01", "2025-02-15", "2025-04-01"));
        Map<String, Object> pq = (Map<String, Object>) parseJson(TwinPencils.calculatePayoffQuoteJson(
                1_000_000, 1_200, "2025-01-01", "2025-01-16", "ACTUAL_365", "ROUND_HALF_UP", 0, null));
        assertEq(1_000_000L, ((Number) pq.get("principalCents")).longValue(), "payoff principalCents");

        parseJson(TwinPencils.compareRoundingModesJson("12.345", 2));
        parseJson(TwinPencils.simulateRoundingLifecycleJson(
                "{\"principalCents\":1000000,\"annualRateBps\":1200,\"termMonths\":12,\"mode\":\"ROUND_HALF_UP\",\"residuePolicy\":\"SWALLOWED\"}"));
        List<Object> rows = (List<Object>) sched.get("schedule");
        String obs = "[" + ((Number) ((Map<String, Object>) rows.get(0)).get("interestCents")).longValue() + ","
                + ((Number) ((Map<String, Object>) rows.get(1)).get("interestCents")).longValue() + ","
                + ((Number) ((Map<String, Object>) rows.get(2)).get("interestCents")).longValue() + "]";
        parseJson(TwinPencils.inferRoundingPolicyJson(1_200_000, 1_200, 12, obs, null, null));

        String tIn = "{\"originationDate\":\"2025-01-01\",\"periodEndDate\":\"2025-02-01\",\"paymentCapturedAt\":\"2025-01-15T18:00:00Z\",\"principalCents\":1000000,\"paymentAmountCents\":100000,\"annualRateBps\":1200,\"cutoffHour\":17,\"cutoffMinute\":0,\"accrualStart\":\"DAY0_INCLUSIVE_HALF_OPEN\"}";
        Map<String, Object> tEv = (Map<String, Object>) parseJson(TwinPencils.evaluatePaymentTimingJson(tIn));
        long obsInt = tEv.get("interestCents") instanceof Number n ? n.longValue() : 0L;
        parseJson(TwinPencils.inferPaymentTimingJson(tIn, obsInt));

        parseJson(TwinPencils.replayDsiLoanJson(
                "{\"startDate\":\"2026-01-01\",\"principalCents\":1000000,\"annualRateBps\":1200,\"convention\":\"ACTUAL_365\",\"roundingMode\":\"ROUND_HALF_UP\",\"asOf\":\"2026-04-01\",\"payments\":[{\"id\":\"short\",\"date\":\"2026-02-01\",\"amountCents\":5000},{\"id\":\"full\",\"date\":\"2026-03-01\",\"amountCents\":50000}]}"));
        parseJson(TwinPencils.evaluateDsiThreeViewJson(
                "{\"startDate\":\"2026-01-01\",\"asOfDate\":\"2026-04-01\",\"principalCents\":1000000,\"annualRateBps\":1200,\"termMonths\":12,\"convention\":\"ACTUAL_365\",\"roundingMode\":\"ROUND_HALF_UP\",\"payments\":[{\"id\":\"p1\",\"date\":\"2026-02-01\",\"amountCents\":88849}]}"));

        String loan = "{\"id\":\"java-smoke-1\",\"name\":\"Java Smoke Loan\",\"billingModel\":\"DAILY_SIMPLE_INTEREST\",\"allocationStrategy\":\"FIFO\",\"convention\":\"ACTUAL_365\",\"roundingMode\":\"ROUND_HALF_UP\",\"paymentFrequency\":\"MONTHLY\",\"startDate\":\"2025-01-01\",\"snapshotDate\":\"2025-03-01\",\"principalCents\":1000000,\"annualRateBps\":1200,\"termMonths\":12,\"deposits\":[{\"id\":\"d1\",\"effectiveDate\":\"2025-02-01\",\"amountCents\":88849}]}";
        String evRaw = TwinPencils.evaluateServicingLoanJson(loan);
        Map<String, Object> cert = (Map<String, Object>) parseJson(TwinPencils.certifyServicingLoanJson(loan));
        assertEq("CERTIFIED", cert.get("status"), "cert status");
        assertEq(7, ((List<Object>) cert.get("invariants")).size(), "cert invariants");
        Map<String, Object> po = (Map<String, Object>) parseJson(TwinPencils.generatePayoffScheduleJson(loan, "2025-03-01", "2025-03-05"));
        assertEq(5, ((List<Object>) po.get("days")).size(), "payoff days");
        parseJson(TwinPencils.evaluateServicingPortfolioJson("[" + loan + "]", null));
        parseJson(TwinPencils.compareInterestMethodsJson(
                "{\"loan\":{\"startDate\":\"2025-01-01\",\"principalCents\":1000000,\"annualRateBps\":1200,\"termMonths\":12},\"a\":{\"billingModel\":\"DAILY_SIMPLE_INTEREST\",\"convention\":\"ACTUAL_365\",\"roundingMode\":\"ROUND_HALF_UP\"},\"b\":{\"billingModel\":\"MONTHLY_ON_BALANCE\",\"convention\":\"THIRTY_360\",\"roundingMode\":\"ROUND_HALF_UP\"},\"closeOn\":\"2025-04-01\"}"));
        parseJson(TwinPencils.monthEndTotalsJson("{\"loan\":" + loan + ",\"from\":\"2025-01-01\",\"through\":\"2025-02-28\"}"));
        parseJson(TwinPencils.monthEndPortfolioTotalsJson("{\"loans\":[" + loan + "],\"from\":\"2025-01-01\",\"through\":\"2025-02-28\"}"));
        parseJson(TwinPencils.splitBetweenOwnersJson("{\"report\":" + evRaw + ",\"owners\":[{\"id\":\"A\",\"shareBps\":6000},{\"id\":\"B\",\"shareBps\":4000}]}"));
        parseJson(TwinPencils.findModificationTermsJson("{\"loan\":" + loan + ",\"effectiveDate\":\"2025-03-01\",\"firstDueDate\":\"2025-04-01\",\"targetPaymentCents\":50000}"));

        // Phase A closed-end extensions
        Map<String, Object> nyPi = (Map<String, Object>) parseJson(TwinPencils.calculatePeriodInterestJson(
                "{\"startDate\":\"2027-01-10\",\"endDate\":\"2027-03-01\",\"principalCents\":1000000,\"annualRateBps\":1200,\"convention\":\"THIRTY_360\",\"oddDaysPlacement\":\"BEFORE_FULL_MONTHS\"}"));
        assertEq(17_333L, ((Number) nyPi.get("interestCents")).longValue(), "NY odd days");
        StringBuilder pmts = new StringBuilder("[");
        for (int i = 0; i < 50; i++) {
            if (i > 0) pmts.append(",");
            int m = 6 + i;
            pmts.append(String.format("{\"date\":\"%04d-%02d-01\",\"amountCents\":24000}", 1978 + m / 12, (m % 12) + 1));
        }
        pmts.append("]");
        Map<String, Object> c7ii = (Map<String, Object>) parseJson(TwinPencils.calculateDatedAprJson(
                "{\"advances\":[{\"date\":\"1978-09-05\",\"amountCents\":180000},{\"date\":\"1979-09-05\",\"amountCents\":180000},{\"date\":\"1980-09-05\",\"amountCents\":180000},{\"date\":\"1981-09-05\",\"amountCents\":180000},{\"date\":\"1979-01-05\",\"amountCents\":100000},{\"date\":\"1980-01-05\",\"amountCents\":100000},{\"date\":\"1981-01-05\",\"amountCents\":100000},{\"date\":\"1982-01-05\",\"amountCents\":100000}],\"payments\":" + pmts + ",\"unitPeriod\":\"MONTHLY\"}"));
        assertTrue(Math.abs(((Number) c7ii.get("annualPercentageRatePct")).doubleValue() - 32.04) < 0.005, "Appendix J (c)(7)(ii)");
        Map<String, Object> reb = (Map<String, Object>) parseJson(TwinPencils.calculatePrecomputedRebateJson(
                "{\"principalCents\":1000000,\"totalPrecomputedInterestCents\":100000,\"totalMonths\":72,\"elapsedMonths\":12,\"method\":\"RULE_OF_78\"}"));
        assertTrue(((List<Object>) reb.get("warnings")).contains("RULE_OF_78_PROHIBITED_OVER_61_MONTHS"), "Rule of 78 warning");

        // Phase B mortgage servicing
        String escIn = "{\"startingBalanceCents\":60000,\"disbursements\":[{\"month\":6,\"amountCents\":180000},{\"month\":12,\"amountCents\":180000}]}";
        String bdIn = "{\"startDate\":\"2026-01-01\",\"principalCents\":40000000,\"termMonths\":360,\"noteAnnualRateBps\":700,\"yearlyReductionsBps\":[200,100]}";
        Map<String, Object> mCert = (Map<String, Object>) parseJson(
                TwinPencils.certifyMortgageServicingJson("{\"escrow\":" + escIn + ",\"buydown\":" + bdIn + "}"));
        assertEq("CERTIFIED", mCert.get("status"), "mortgage cert status");

        // Phase C revolving credit & HELOC
        String revIn = "{\"cycleStartDate\":\"2026-01-01\",\"cycleEndDate\":\"2026-01-30\",\"priorStatementBalanceCents\":100000,\"priorMinPaymentDueCents\":5000,\"buckets\":[{\"id\":\"p\",\"kind\":\"PURCHASE\",\"openingBalanceCents\":100000,\"annualRateBps\":1800},{\"id\":\"c\",\"kind\":\"CASH_ADVANCE\",\"openingBalanceCents\":50000,\"annualRateBps\":2800}],\"transactions\":[{\"date\":\"2026-01-01\",\"kind\":\"PAYMENT\",\"amountCents\":50000}]}";
        Map<String, Object> rCert = (Map<String, Object>) parseJson(
                TwinPencils.certifyRevolvingAccountJson("{\"cycle\":" + revIn + "}"));
        assertEq("CERTIFIED", rCert.get("status"), "revolving cert status");

        // Phase D commercial facilities, MCA & ASC 842 leasing
        Map<String, Object> fac = (Map<String, Object>) parseJson(TwinPencils.evaluateCreditFacilityJson(
                "{\"startDate\":\"2026-01-01\",\"commitmentMinorUnits\":100000000,\"termMonths\":6,\"annualRateBps\":800,\"draws\":[{\"period\":1,\"amountMinorUnits\":40000000}],\"repayments\":[{\"period\":5,\"amountMinorUnits\":40000000}]}"));
        assertEq(0L, ((Number) fac.get("endingDrawnMinorUnits")).longValue(), "facility ending drawn");
        Map<String, Object> mca = (Map<String, Object>) parseJson(TwinPencils.evaluateMcaFactorLoanJson(
                "{\"startDate\":\"2026-01-01\",\"advanceAmountMinorUnits\":10000000,\"factorRateMillionths\":1250000,\"paymentCount\":100,\"paymentFrequencyDays\":7}"));
        assertEq(12_500_000L, ((Number) mca.get("paybackAmountMinorUnits")).longValue(), "MCA payback");
        Map<String, Object> lease = (Map<String, Object>) parseJson(TwinPencils.evaluateLeaseScheduleJson(
                "{\"startDate\":\"2026-01-01\",\"termMonths\":36,\"monthlyLeasePaymentMinorUnits\":100000,\"discountRateBps\":600,\"classification\":\"FINANCE\"}"));
        assertEq(36, ((List<Object>) lease.get("periods")).size(), "lease periods");
    }

    private static void testNegativeGuards() {
        expectStatus(TwinPencilsException.STATUS_ERR_INVALID_UTF8, () ->
                TwinPencils.calculateLoanScheduleJson("2025-01-01\0", 1_000_000, 1_200, 12, null), "embedded NUL");
        expectStatus(TwinPencilsException.STATUS_ERR_INVALID_JSON, () ->
                TwinPencils.calculateFixedMonthlyJson("{not-json"), "malformed JSON");
        expectStatus(TwinPencilsException.STATUS_ERR_ENGINE, () ->
                TwinPencils.calculateLoanScheduleJson("2025-01-01", 1_000_000, 1_200, 12, Double.NaN), "NaN rate");
        expectStatus(TwinPencilsException.STATUS_ERR_ENGINE, () ->
                TwinPencils.calculateLoanScheduleJson("2025-01-01", 1_000_000, 1_200, 12, Double.POSITIVE_INFINITY), "Inf rate");
        expectStatus(TwinPencilsException.STATUS_ERR_ENGINE, () ->
                TwinPencils.calculateLoanScheduleJson("2025-01-01", TwinPencils.maxMonetaryCents() + 1, 1_200, 12, null), "overflow");
        expectStatus(TwinPencilsException.STATUS_ERR_ENGINE, () ->
                TwinPencils.calculateLoanScheduleJson("2025-01-01", 1_000_000, 1_200, 0, null), "zero term");
    }

    private static void testConcurrency() throws Exception {
        try (ExecutorService pool = Executors.newFixedThreadPool(8)) {
            List<Callable<Integer>> tasks = new ArrayList<>();
            for (int i = 0; i < 8; i++) {
                final int idx = i;
                tasks.add(() -> {
                    for (int j = 0; j < 20; j++) {
                        String raw = TwinPencils.calculateLoanScheduleJson(
                                "2025-01-01", 1_200_000L + idx * 100L, 1_200, 12, null);
                        assertTrue(raw.contains("\"regularPaymentCents\":"), "thread result");
                    }
                    return idx;
                });
            }
            for (Future<Integer> f : pool.invokeAll(tasks)) {
                f.get();
            }
        }
    }

    private static void expectStatus(int expected, Runnable fn, String label) {
        try {
            fn.run();
        } catch (TwinPencilsException e) {
            assertEq(expected, e.status(), label + " status");
            return;
        }
        throw new AssertionError("expected TwinPencilsException(" + expected + ") for " + label);
    }

    private static void assertEq(Object expected, Object actual, String label) {
        if (!Objects.equals(expected, actual)) {
            throw new AssertionError(label + ": expected=" + expected + " actual=" + actual);
        }
    }

    private static void assertTrue(boolean cond, String label) {
        if (!cond) {
            throw new AssertionError("assertion failed: " + label);
        }
    }

    private static boolean jsonEqual(Object a, Object b) {
        if (a == null || b == null) return a == b;
        if (a instanceof Number na && b instanceof Number nb) {
            if (na instanceof Long && nb instanceof Long) return na.longValue() == nb.longValue();
            return Double.compare(na.doubleValue(), nb.doubleValue()) == 0;
        }
        if (a instanceof Map<?, ?> ma && b instanceof Map<?, ?> mb) {
            if (ma.size() != mb.size()) return false;
            for (var e : ma.entrySet()) {
                if (!mb.containsKey(e.getKey()) || !jsonEqual(e.getValue(), mb.get(e.getKey()))) return false;
            }
            return true;
        }
        if (a instanceof List<?> la && b instanceof List<?> lb) {
            if (la.size() != lb.size()) return false;
            for (int i = 0; i < la.size(); i++) {
                if (!jsonEqual(la.get(i), lb.get(i))) return false;
            }
            return true;
        }
        return a.equals(b);
    }

    private static String toJson(Object v) {
        if (v == null) return "null";
        if (v instanceof Boolean b) return b ? "true" : "false";
        if (v instanceof Number n) return n.toString();
        if (v instanceof String s) return NativeLib.jsonQuote(s);
        if (v instanceof List<?> l) {
            StringBuilder sb = new StringBuilder("[");
            for (int i = 0; i < l.size(); i++) {
                if (i > 0) sb.append(',');
                sb.append(toJson(l.get(i)));
            }
            return sb.append(']').toString();
        }
        if (v instanceof Map<?, ?> m) {
            StringBuilder sb = new StringBuilder("{");
            boolean first = true;
            for (var e : m.entrySet()) {
                if (!first) sb.append(',');
                first = false;
                sb.append(NativeLib.jsonQuote(String.valueOf(e.getKey()))).append(':').append(toJson(e.getValue()));
            }
            return sb.append('}').toString();
        }
        throw new IllegalArgumentException("unsupported json type: " + v.getClass());
    }

    private static Object parseJson(String s) {
        return new JsonParser(s).parse();
    }

    private static final class JsonParser {
        private final String s;
        private int pos;

        JsonParser(String s) {
            this.s = s;
        }

        Object parse() {
            skipWs();
            Object v = readValue();
            skipWs();
            if (pos != s.length()) throw new IllegalArgumentException("trailing JSON at " + pos);
            return v;
        }

        private void skipWs() {
            while (pos < s.length() && Character.isWhitespace(s.charAt(pos))) pos++;
        }

        private Object readValue() {
            skipWs();
            if (pos >= s.length()) throw new IllegalArgumentException("unexpected EOF");
            char c = s.charAt(pos);
            return switch (c) {
                case '{' -> readObject();
                case '[' -> readArray();
                case '"' -> readString();
                case 't' -> { expect("true"); yield Boolean.TRUE; }
                case 'f' -> { expect("false"); yield Boolean.FALSE; }
                case 'n' -> { expect("null"); yield null; }
                default -> readNumber();
            };
        }

        private void expect(String tok) {
            if (!s.startsWith(tok, pos)) throw new IllegalArgumentException("expected " + tok + " at " + pos);
            pos += tok.length();
        }

        private Map<String, Object> readObject() {
            pos++;
            Map<String, Object> map = new LinkedHashMap<>();
            skipWs();
            if (pos < s.length() && s.charAt(pos) == '}') { pos++; return map; }
            while (true) {
                skipWs();
                String key = readString();
                skipWs();
                if (pos >= s.length() || s.charAt(pos++) != ':') throw new IllegalArgumentException("expected ':' at " + pos);
                map.put(key, readValue());
                skipWs();
                char next = s.charAt(pos++);
                if (next == '}') return map;
                if (next != ',') throw new IllegalArgumentException("expected ',' or '}' at " + (pos - 1));
            }
        }

        private List<Object> readArray() {
            pos++;
            List<Object> list = new ArrayList<>();
            skipWs();
            if (pos < s.length() && s.charAt(pos) == ']') { pos++; return list; }
            while (true) {
                list.add(readValue());
                skipWs();
                char next = s.charAt(pos++);
                if (next == ']') return list;
                if (next != ',') throw new IllegalArgumentException("expected ',' or ']' at " + (pos - 1));
            }
        }

        private String readString() {
            if (s.charAt(pos++) != '"') throw new IllegalArgumentException("expected '\"' at " + (pos - 1));
            StringBuilder sb = new StringBuilder();
            while (pos < s.length()) {
                char c = s.charAt(pos++);
                if (c == '"') return sb.toString();
                if (c == '\\') {
                    char esc = s.charAt(pos++);
                    switch (esc) {
                        case '"', '\\', '/' -> sb.append(esc);
                        case 'b' -> sb.append('\b');
                        case 'f' -> sb.append('\f');
                        case 'n' -> sb.append('\n');
                        case 'r' -> sb.append('\r');
                        case 't' -> sb.append('\t');
                        case 'u' -> {
                            int code = Integer.parseInt(s.substring(pos, pos + 4), 16);
                            sb.append((char) code);
                            pos += 4;
                        }
                        default -> throw new IllegalArgumentException("bad escape \\" + esc);
                    }
                } else {
                    sb.append(c);
                }
            }
            throw new IllegalArgumentException("unterminated string");
        }

        private Number readNumber() {
            int start = pos;
            if (s.charAt(pos) == '-') pos++;
            while (pos < s.length() && Character.isDigit(s.charAt(pos))) pos++;
            boolean isFloat = false;
            if (pos < s.length() && s.charAt(pos) == '.') {
                isFloat = true;
                pos++;
                while (pos < s.length() && Character.isDigit(s.charAt(pos))) pos++;
            }
            if (pos < s.length() && (s.charAt(pos) == 'e' || s.charAt(pos) == 'E')) {
                isFloat = true;
                pos++;
                if (pos < s.length() && (s.charAt(pos) == '+' || s.charAt(pos) == '-')) pos++;
                while (pos < s.length() && Character.isDigit(s.charAt(pos))) pos++;
            }
            String num = s.substring(start, pos);
            return isFloat ? Double.parseDouble(num) : Long.parseLong(num);
        }
    }
}
