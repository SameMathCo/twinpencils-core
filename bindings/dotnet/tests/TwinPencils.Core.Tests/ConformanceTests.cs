using System.Text.Json.Nodes;
using TwinPencils.Core;
using Xunit;

namespace TwinPencils.Core.Tests;

public class ConformanceTests
{
    private static string FindRepoRoot()
    {
        var dir = new DirectoryInfo(AppContext.BaseDirectory);
        while (dir is not null)
        {
            if (Directory.Exists(Path.Combine(dir.FullName, "reference-data", "installments", "v1")))
            {
                return dir.FullName;
            }
            dir = dir.Parent;
        }
        throw new DirectoryNotFoundException("Could not locate repo root from " + AppContext.BaseDirectory);
    }

    [Fact]
    public void Metadata()
    {
        Assert.Equal(1u, TwinPencilsClient.AbiVersion());
        Assert.True(TwinPencilsClient.MaxMonetaryCents() > 0);
        string ver = TwinPencilsClient.CoreVersion();
        Assert.Contains("twinpencils-core 0.21.0", ver);
        Assert.Contains("Rust/FFI", ver);
    }

    [Fact]
    public void All30GoldenInstallmentFixtures()
    {
        string root = FindRepoRoot();
        string rules = File.ReadAllText(Path.Combine(root, "products", "fixed-installment", "v1", "rules.json"));
        string inputsDir = Path.Combine(root, "reference-data", "installments", "v1", "inputs");
        string expectedDir = Path.Combine(root, "reference-data", "installments", "v1", "expected");
        string[] files = Directory.GetFiles(inputsDir, "*.json").OrderBy(p => p, StringComparer.Ordinal).ToArray();
        Assert.Equal(30, files.Length);
        foreach (string inputPath in files)
        {
            string name = Path.GetFileName(inputPath);
            string log = File.ReadAllText(inputPath);
            string expected = File.ReadAllText(Path.Combine(expectedDir, name));
            string actual = TwinPencilsClient.ValidateTransactionLogJson(log, rules);
            Assert.True(JsonNode.DeepEquals(JsonNode.Parse(expected), JsonNode.Parse(actual)),
                $"mismatch on {name}");
        }
    }

    [Fact]
    public void All21FixedMonthlyContractVectors()
    {
        string root = FindRepoRoot();
        var all = new List<JsonNode>();
        foreach (string fname in new[] { "examples.json", "errors.json" })
        {
            string raw = File.ReadAllText(Path.Combine(root, "contracts", "fixed-monthly", "v1", fname));
            var arr = JsonNode.Parse(raw)!.AsArray();
            foreach (var item in arr)
            {
                all.Add(item!);
            }
        }
        Assert.Equal(21, all.Count);
        foreach (var tc in all)
        {
            string name = tc["name"]!.GetValue<string>();
            string inputJson = tc["input"] is null ? "null" : tc["input"]!.ToJsonString();
            string actual = TwinPencilsClient.CalculateFixedMonthlyJson(inputJson);
            Assert.True(JsonNode.DeepEquals(tc["expected"], JsonNode.Parse(actual)),
                $"mismatch on {name}");
        }
    }

    [Fact]
    public void AllRemainingCoreApis()
    {
        var sched = JsonNode.Parse(TwinPencilsClient.CalculateLoanScheduleJson("2025-01-01", 1_200_000, 1_200, 12))!;
        Assert.Equal(106_619L, sched["regularPaymentCents"]!.GetValue<long>());

        const string vcase = """{"loan":{"id":"dn-verify-1","loanAmount":10000.0,"annualInterestRate":0.12,"term":12,"startDate":"2025-01-01","payments":[]},"reported":{}}""";
        string vport = "[" + vcase + "]";
        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.VerifyLoanJson(vcase, "2025-02-01")));
        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.VerifyPortfolioJson(vport, "2025-02-01")));
        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.ExplainLoanDifferencesJson(vcase, "2025-02-01")));
        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.ExplainPortfolioDifferencesJson(vport, "2025-02-01")));

        const string flIn = """{"version":"fee-ledger.v1","loanId":"dn-fl-1","asOf":"2025-03-01","contract":{"startDate":"2025-01-01","principalCents":100000,"annualRateBps":1200,"termMonths":3,"waterfall":"FEES_INTEREST_PRINCIPAL","feeRules":[]},"events":[]}""";
        string flRes = TwinPencilsClient.ReplayFeeLedgerJson(flIn);
        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.CompareFeeLedgerJson(flRes)));

        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.CompareCalendarsJson("2025-01-01", "2025-02-01", 1_000_000, 1_200)));
        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.CheckCalendarAdditivityJson("2025-01-01", "2025-02-15", "2025-04-01")));
        var pq = JsonNode.Parse(TwinPencilsClient.CalculatePayoffQuoteJson(1_000_000, 1_200, "2025-01-01", "2025-01-16"))!;
        Assert.Equal(1_000_000L, pq["principalCents"]!.GetValue<long>());

        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.CompareRoundingModesJson("12.345", 2)));
        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.SimulateRoundingLifecycleJson(
            """{"principalCents":1000000,"annualRateBps":1200,"termMonths":12,"mode":"ROUND_HALF_UP","residuePolicy":"SWALLOWED"}""")));
        var rows = sched["schedule"]!.AsArray();
        string obs = $"[{rows[0]!["interestCents"]!.GetValue<long>()},{rows[1]!["interestCents"]!.GetValue<long>()},{rows[2]!["interestCents"]!.GetValue<long>()}]";
        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.InferRoundingPolicyJson(1_200_000, 1_200, 12, obs)));

        const string tIn = """{"originationDate":"2025-01-01","periodEndDate":"2025-02-01","paymentCapturedAt":"2025-01-15T18:00:00Z","principalCents":1000000,"paymentAmountCents":100000,"annualRateBps":1200,"cutoffHour":17,"cutoffMinute":0,"accrualStart":"DAY0_INCLUSIVE_HALF_OPEN"}""";
        var tEv = JsonNode.Parse(TwinPencilsClient.EvaluatePaymentTimingJson(tIn))!;
        long obsInt = tEv["interestCents"]?.GetValue<long>() ?? 0L;
        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.InferPaymentTimingJson(tIn, obsInt)));

        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.ReplayDsiLoanJson(
            """{"startDate":"2026-01-01","principalCents":1000000,"annualRateBps":1200,"convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","asOf":"2026-04-01","payments":[{"id":"short","date":"2026-02-01","amountCents":5000},{"id":"full","date":"2026-03-01","amountCents":50000}]}""")));
        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.EvaluateDsiThreeViewJson(
            """{"startDate":"2026-01-01","asOfDate":"2026-04-01","principalCents":1000000,"annualRateBps":1200,"termMonths":12,"convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","payments":[{"id":"p1","date":"2026-02-01","amountCents":88849}]}""")));

        const string loan = """{"id":"dn-smoke-1","name":"DotNet Smoke Loan","billingModel":"DAILY_SIMPLE_INTEREST","allocationStrategy":"FIFO","convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","paymentFrequency":"MONTHLY","startDate":"2025-01-01","snapshotDate":"2025-03-01","principalCents":1000000,"annualRateBps":1200,"termMonths":12,"deposits":[{"id":"d1","effectiveDate":"2025-02-01","amountCents":88849}]}""";
        string evRaw = TwinPencilsClient.EvaluateServicingLoanJson(loan);
        var cert = JsonNode.Parse(TwinPencilsClient.CertifyServicingLoanJson(loan))!;
        Assert.Equal("CERTIFIED", cert["status"]!.GetValue<string>());
        Assert.Equal(7, cert["invariants"]!.AsArray().Count);
        var po = JsonNode.Parse(TwinPencilsClient.GeneratePayoffScheduleJson(loan, "2025-03-01", "2025-03-05"))!;
        Assert.Equal(5, po["days"]!.AsArray().Count);
        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.EvaluateServicingPortfolioJson("[" + loan + "]")));
        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.CompareInterestMethodsJson(
            """{"loan":{"startDate":"2025-01-01","principalCents":1000000,"annualRateBps":1200,"termMonths":12},"a":{"billingModel":"DAILY_SIMPLE_INTEREST","convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP"},"b":{"billingModel":"MONTHLY_ON_BALANCE","convention":"THIRTY_360","roundingMode":"ROUND_HALF_UP"},"closeOn":"2025-04-01"}""")));
        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.MonthEndTotalsJson("{\"loan\":" + loan + ",\"from\":\"2025-01-01\",\"through\":\"2025-02-28\"}")));
        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.MonthEndPortfolioTotalsJson("{\"loans\":[" + loan + "],\"from\":\"2025-01-01\",\"through\":\"2025-02-28\"}")));
        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.SplitBetweenOwnersJson("{\"report\":" + evRaw + ",\"owners\":[{\"id\":\"A\",\"shareBps\":6000},{\"id\":\"B\",\"shareBps\":4000}]}")));
        Assert.NotNull(JsonNode.Parse(TwinPencilsClient.FindModificationTermsJson("{\"loan\":" + loan + ",\"effectiveDate\":\"2025-03-01\",\"firstDueDate\":\"2025-04-01\",\"targetPaymentCents\":50000}")));
    }

    [Fact]
    public void NegativeAndAdversarialGuards()
    {
        var eNul = Assert.Throws<TwinPencilsException>(() =>
            TwinPencilsClient.CalculateLoanScheduleJson("2025-01-01\0", 1_000_000, 1_200, 12));
        Assert.Equal(TwinPencilsException.StatusErrInvalidUtf8, eNul.Status);

        var eJson = Assert.Throws<TwinPencilsException>(() =>
            TwinPencilsClient.CalculateFixedMonthlyJson("{not-json"));
        Assert.Equal(TwinPencilsException.StatusErrInvalidJson, eJson.Status);

        Assert.Equal(TwinPencilsException.StatusErrEngine, Assert.Throws<TwinPencilsException>(() =>
            TwinPencilsClient.CalculateLoanScheduleJson("2025-01-01", 1_000_000, 1_200, 12, double.NaN)).Status);
        Assert.Equal(TwinPencilsException.StatusErrEngine, Assert.Throws<TwinPencilsException>(() =>
            TwinPencilsClient.CalculateLoanScheduleJson("2025-01-01", 1_000_000, 1_200, 12, double.PositiveInfinity)).Status);
        Assert.Equal(TwinPencilsException.StatusErrEngine, Assert.Throws<TwinPencilsException>(() =>
            TwinPencilsClient.CalculateLoanScheduleJson("2025-01-01", TwinPencilsClient.MaxMonetaryCents() + 1, 1_200, 12)).Status);
        Assert.Equal(TwinPencilsException.StatusErrEngine, Assert.Throws<TwinPencilsException>(() =>
            TwinPencilsClient.CalculateLoanScheduleJson("2025-01-01", 1_000_000, 1_200, 0)).Status);
    }

    [Fact]
    public void ConcurrentCalls()
    {
        Parallel.For(0, 8, i =>
        {
            for (int j = 0; j < 20; j++)
            {
                string raw = TwinPencilsClient.CalculateLoanScheduleJson("2025-01-01", 1_200_000L + i * 100L, 1_200, 12);
                Assert.Contains("\"regularPaymentCents\":", raw);
            }
        });
    }
}
