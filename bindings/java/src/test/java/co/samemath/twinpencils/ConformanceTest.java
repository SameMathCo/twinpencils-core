package co.samemath.twinpencils;

import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import org.junit.jupiter.api.Test;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.Callable;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.stream.Stream;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

class ConformanceTest {
    private static final ObjectMapper MAPPER = new ObjectMapper();
    private static final Path REPO_ROOT = Path.of("").toAbsolutePath().resolve("../..").normalize();

    @Test
    void metadata() {
        assertEquals(1, TwinPencils.abiVersion());
        assertTrue(TwinPencils.maxMonetaryCents() > 0);
        String ver = TwinPencils.coreVersion();
        assertTrue(ver.contains("twinpencils-core 0.27.0"), ver);
        assertTrue(ver.contains("Rust/FFI"), ver);
    }

    @Test
    void all30GoldenInstallmentFixtures() throws Exception {
        String rules = Files.readString(REPO_ROOT.resolve("products/fixed-installment/v1/rules.json"));
        Path inputsDir = REPO_ROOT.resolve("reference-data/installments/v1/inputs");
        Path expectedDir = REPO_ROOT.resolve("reference-data/installments/v1/expected");
        List<Path> files;
        try (Stream<Path> s = Files.list(inputsDir)) {
            files = s.filter(p -> p.toString().endsWith(".json")).sorted().toList();
        }
        assertEquals(30, files.size());
        for (Path inputPath : files) {
            String log = Files.readString(inputPath);
            String expected = Files.readString(expectedDir.resolve(inputPath.getFileName()));
            String actual = TwinPencils.validateTransactionLogJson(log, rules);
            assertEquals(MAPPER.readTree(expected), MAPPER.readTree(actual),
                    "mismatch on " + inputPath.getFileName());
        }
    }

    @Test
    void all21FixedMonthlyContractVectors() throws Exception {
        List<JsonNode> all = new ArrayList<>();
        for (String name : List.of("examples.json", "errors.json")) {
            JsonNode arr = MAPPER.readTree(REPO_ROOT.resolve("contracts/fixed-monthly/v1/" + name).toFile());
            arr.forEach(all::add);
        }
        assertEquals(21, all.size());
        for (JsonNode tc : all) {
            String actual = TwinPencils.calculateFixedMonthlyJson(MAPPER.writeValueAsString(tc.get("input")));
            assertEquals(tc.get("expected"), MAPPER.readTree(actual),
                    "mismatch on " + tc.get("name").asText());
        }
    }

    @Test
    void allRemainingCoreApis() throws Exception {
        JsonNode sched = MAPPER.readTree(TwinPencils.calculateLoanScheduleJson("2025-01-01", 1_200_000, 1_200, 12, null));
        assertEquals(106_619, sched.get("regularPaymentCents").asLong());

        String vcase = "{\"loan\":{\"id\":\"java-verify-1\",\"loanAmount\":10000.0,\"annualInterestRate\":0.12,\"term\":12,\"startDate\":\"2025-01-01\",\"payments\":[]},\"reported\":{}}";
        String vport = "[" + vcase + "]";
        MAPPER.readTree(TwinPencils.verifyLoanJson(vcase, "2025-02-01"));
        MAPPER.readTree(TwinPencils.verifyPortfolioJson(vport, "2025-02-01"));
        MAPPER.readTree(TwinPencils.explainLoanDifferencesJson(vcase, "2025-02-01"));
        MAPPER.readTree(TwinPencils.explainPortfolioDifferencesJson(vport, "2025-02-01"));

        String flIn = "{\"version\":\"fee-ledger.v1\",\"loanId\":\"java-fl-1\",\"asOf\":\"2025-03-01\",\"contract\":{\"startDate\":\"2025-01-01\",\"principalCents\":100000,\"annualRateBps\":1200,\"termMonths\":3,\"waterfall\":\"FEES_INTEREST_PRINCIPAL\",\"feeRules\":[]},\"events\":[]}";
        String flRes = TwinPencils.replayFeeLedgerJson(flIn);
        MAPPER.readTree(TwinPencils.compareFeeLedgerJson(flRes, null));

        MAPPER.readTree(TwinPencils.compareCalendarsJson("2025-01-01", "2025-02-01", 1_000_000, 1_200, "ROUND_HALF_UP", null));
        MAPPER.readTree(TwinPencils.checkCalendarAdditivityJson("2025-01-01", "2025-02-15", "2025-04-01"));
        JsonNode pq = MAPPER.readTree(TwinPencils.calculatePayoffQuoteJson(
                1_000_000, 1_200, "2025-01-01", "2025-01-16", "ACTUAL_365", "ROUND_HALF_UP", 0, null));
        assertEquals(1_000_000, pq.get("principalCents").asLong());

        MAPPER.readTree(TwinPencils.compareRoundingModesJson("12.345", 2));
        MAPPER.readTree(TwinPencils.simulateRoundingLifecycleJson(
                "{\"principalCents\":1000000,\"annualRateBps\":1200,\"termMonths\":12,\"mode\":\"ROUND_HALF_UP\",\"residuePolicy\":\"SWALLOWED\"}"));
        JsonNode rows = sched.get("schedule");
        String obs = "[" + rows.get(0).get("interestCents").asLong() + ","
                + rows.get(1).get("interestCents").asLong() + ","
                + rows.get(2).get("interestCents").asLong() + "]";
        MAPPER.readTree(TwinPencils.inferRoundingPolicyJson(1_200_000, 1_200, 12, obs, null, null));

        String tIn = "{\"originationDate\":\"2025-01-01\",\"periodEndDate\":\"2025-02-01\",\"paymentCapturedAt\":\"2025-01-15T18:00:00Z\",\"principalCents\":1000000,\"paymentAmountCents\":100000,\"annualRateBps\":1200,\"cutoffHour\":17,\"cutoffMinute\":0,\"accrualStart\":\"DAY0_INCLUSIVE_HALF_OPEN\"}";
        JsonNode tEv = MAPPER.readTree(TwinPencils.evaluatePaymentTimingJson(tIn));
        long obsInt = tEv.has("interestCents") ? tEv.get("interestCents").asLong() : 0L;
        MAPPER.readTree(TwinPencils.inferPaymentTimingJson(tIn, obsInt));

        MAPPER.readTree(TwinPencils.replayDsiLoanJson(
                "{\"startDate\":\"2026-01-01\",\"principalCents\":1000000,\"annualRateBps\":1200,\"convention\":\"ACTUAL_365\",\"roundingMode\":\"ROUND_HALF_UP\",\"asOf\":\"2026-04-01\",\"payments\":[{\"id\":\"short\",\"date\":\"2026-02-01\",\"amountCents\":5000},{\"id\":\"full\",\"date\":\"2026-03-01\",\"amountCents\":50000}]}"));
        MAPPER.readTree(TwinPencils.evaluateDsiThreeViewJson(
                "{\"startDate\":\"2026-01-01\",\"asOfDate\":\"2026-04-01\",\"principalCents\":1000000,\"annualRateBps\":1200,\"termMonths\":12,\"convention\":\"ACTUAL_365\",\"roundingMode\":\"ROUND_HALF_UP\",\"payments\":[{\"id\":\"p1\",\"date\":\"2026-02-01\",\"amountCents\":88849}]}"));

        String loan = "{\"id\":\"java-smoke-1\",\"name\":\"Java Smoke Loan\",\"billingModel\":\"DAILY_SIMPLE_INTEREST\",\"allocationStrategy\":\"FIFO\",\"convention\":\"ACTUAL_365\",\"roundingMode\":\"ROUND_HALF_UP\",\"paymentFrequency\":\"MONTHLY\",\"startDate\":\"2025-01-01\",\"snapshotDate\":\"2025-03-01\",\"principalCents\":1000000,\"annualRateBps\":1200,\"termMonths\":12,\"deposits\":[{\"id\":\"d1\",\"effectiveDate\":\"2025-02-01\",\"amountCents\":88849}]}";
        String evRaw = TwinPencils.evaluateServicingLoanJson(loan);
        JsonNode cert = MAPPER.readTree(TwinPencils.certifyServicingLoanJson(loan));
        assertEquals("CERTIFIED", cert.get("status").asText());
        assertEquals(7, cert.get("invariants").size());
        JsonNode po = MAPPER.readTree(TwinPencils.generatePayoffScheduleJson(loan, "2025-03-01", "2025-03-05"));
        assertEquals(5, po.get("days").size());
        MAPPER.readTree(TwinPencils.evaluateServicingPortfolioJson("[" + loan + "]", null));
        MAPPER.readTree(TwinPencils.compareInterestMethodsJson(
                "{\"loan\":{\"startDate\":\"2025-01-01\",\"principalCents\":1000000,\"annualRateBps\":1200,\"termMonths\":12},\"a\":{\"billingModel\":\"DAILY_SIMPLE_INTEREST\",\"convention\":\"ACTUAL_365\",\"roundingMode\":\"ROUND_HALF_UP\"},\"b\":{\"billingModel\":\"MONTHLY_ON_BALANCE\",\"convention\":\"THIRTY_360\",\"roundingMode\":\"ROUND_HALF_UP\"},\"closeOn\":\"2025-04-01\"}"));
        MAPPER.readTree(TwinPencils.monthEndTotalsJson("{\"loan\":" + loan + ",\"from\":\"2025-01-01\",\"through\":\"2025-02-28\"}"));
        MAPPER.readTree(TwinPencils.monthEndPortfolioTotalsJson("{\"loans\":[" + loan + "],\"from\":\"2025-01-01\",\"through\":\"2025-02-28\"}"));
        MAPPER.readTree(TwinPencils.splitBetweenOwnersJson("{\"report\":" + evRaw + ",\"owners\":[{\"id\":\"A\",\"shareBps\":6000},{\"id\":\"B\",\"shareBps\":4000}]}"));
        MAPPER.readTree(TwinPencils.findModificationTermsJson("{\"loan\":" + loan + ",\"effectiveDate\":\"2025-03-01\",\"firstDueDate\":\"2025-04-01\",\"targetPaymentCents\":50000}"));
    }

    @Test
    void negativeAndAdversarialGuards() {
        TwinPencilsException eNul = assertThrows(TwinPencilsException.class, () ->
                TwinPencils.calculateLoanScheduleJson("2025-01-01\0", 1_000_000, 1_200, 12, null));
        assertEquals(TwinPencilsException.STATUS_ERR_INVALID_UTF8, eNul.status());

        TwinPencilsException eJson = assertThrows(TwinPencilsException.class, () ->
                TwinPencils.calculateFixedMonthlyJson("{not-json"));
        assertEquals(TwinPencilsException.STATUS_ERR_INVALID_JSON, eJson.status());

        assertEquals(TwinPencilsException.STATUS_ERR_ENGINE, assertThrows(TwinPencilsException.class, () ->
                TwinPencils.calculateLoanScheduleJson("2025-01-01", 1_000_000, 1_200, 12, Double.NaN)).status());
        assertEquals(TwinPencilsException.STATUS_ERR_ENGINE, assertThrows(TwinPencilsException.class, () ->
                TwinPencils.calculateLoanScheduleJson("2025-01-01", 1_000_000, 1_200, 12, Double.POSITIVE_INFINITY)).status());
        assertEquals(TwinPencilsException.STATUS_ERR_ENGINE, assertThrows(TwinPencilsException.class, () ->
                TwinPencils.calculateLoanScheduleJson("2025-01-01", TwinPencils.maxMonetaryCents() + 1, 1_200, 12, null)).status());
        assertEquals(TwinPencilsException.STATUS_ERR_ENGINE, assertThrows(TwinPencilsException.class, () ->
                TwinPencils.calculateLoanScheduleJson("2025-01-01", 1_000_000, 1_200, 0, null)).status());
    }

    @Test
    void multithreadedConcurrency() throws Exception {
        try (ExecutorService pool = Executors.newFixedThreadPool(8)) {
            List<Callable<Integer>> tasks = new ArrayList<>();
            for (int i = 0; i < 8; i++) {
                final int idx = i;
                tasks.add(() -> {
                    for (int j = 0; j < 20; j++) {
                        String raw = TwinPencils.calculateLoanScheduleJson(
                                "2025-01-01", 1_200_000L + idx * 100L, 1_200, 12, null);
                        assertTrue(raw.contains("\"regularPaymentCents\":"));
                    }
                    return idx;
                });
            }
            for (Future<Integer> f : pool.invokeAll(tasks)) {
                f.get();
            }
        }
    }
}
