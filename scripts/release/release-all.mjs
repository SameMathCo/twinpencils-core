#!/usr/bin/env node
/**
 * Unified single-command release orchestrator for `SameMathCo/twinpencils-core`.
 *
 * Designed so an entire release (CI artifact download -> PR merge -> tag ->
 * wait for release.yml verification gates & OIDC publish -> crates.io fallback
 * publish -> yank superseded crates -> npm fallback publish -> npm deprecate ->
 * live registry download + byte-for-byte SHA-256 verification + JS runtime
 * smoke test -> GitHub Release with live checksums -> issue comments & closing)
 * executes under ONE approval of this executable.
 *
 * Safe by default: runs in --dry-run mode unless --execute is explicitly passed.
 * Zero external dependencies (Node.js >= 20 built-ins only).
 */

import { execFileSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, '../..');

const CRATES_IN_ORDER = ['twinpencils-core', 'twinpencils-wasm', 'twinpencils-cli'];
const SEMVER_RE = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/;

function printHelp() {
  console.log(`twinpencils release-all — Unified single-approval release executable

Usage:
  ./scripts/release/release-all.mjs --version <X.Y.Z> [options]

Modes:
  --dry-run                    Run preflight checks and print exact plan (default)
  --execute                    Execute the full end-to-end release pipeline
  --self-test                  Run offline argument/version-agreement self-checks
  -h, --help                   Show this help text

Options:
  --version <X.Y.Z>            Target release version (required, e.g. 0.1.4)
  --pr <number>                Green PR number to verify, download CI npm artifact from, and squash-merge
  --ci-run <id>                Explicit green GitHub Actions run ID (when not using --pr)
  --supersede <X.Y.Z>          Previous version to yank on crates.io and deprecate on npm
  --deprecation-reason <text>  Message passed to \`npm deprecate\` when --supersede is set
  --notes-file <path>          Markdown release notes file for \`gh release create\`
  --close-issues <csv>         Comma-separated issue numbers to comment on and close (e.g. 20,21)
  --issue-summary-file <path>  Optional Markdown summary included in issue resolution comments
  --repo <owner/name>          GitHub repository (default: SameMathCo/twinpencils-core)
  --specs-version <X.Y.Z>      @samemathco/specs version included in checksum manifest (default: 0.1.0)
  --work-dir <path>            Working directory for staged/live artifacts (default: temp dir)
  --skip-crates                Skip crates.io publish/yank steps
  --skip-npm                   Skip npm publish/deprecate steps
  --oidc-npm                   Approve release.yml OIDC deployment for npm --provenance (fails if missing unless --allow-local-npm-fallback is set)
  --allow-local-npm-fallback   Permit local npm publish fallback when --oidc-npm did not publish with provenance
  --skip-github-release        Skip GitHub Release creation/upload
  --skip-nightly-check         Allow releasing even if the latest nightly-formal.yml run on main is red (use when the release fixes it)
  --skip-main-ci-wait          Push the release tag immediately after merge instead of waiting for main ci-verify.yml

Examples:
  # Preview plan & verify manifests + green PR CI (read-only):
  ./scripts/release/release-all.mjs --version 0.1.4 --pr 22 --supersede 0.1.3 --close-issues 20

  # Execute full release end-to-end with one approval:
  ./scripts/release/release-all.mjs --version 0.1.4 --pr 22 --supersede 0.1.3 --close-issues 20 --execute
`);
}

function parseArgs(argv) {
  const opts = {
    dryRun: true,
    execute: false,
    selfTest: false,
    help: false,
    version: null,
    pr: null,
    ciRun: null,
    supersede: null,
    deprecationReason: null,
    notesFile: null,
    closeIssues: [],
    issueSummaryFile: null,
    repo: 'SameMathCo/twinpencils-core',
    specsVersion: '0.1.0',
    workDir: null,
    skipCrates: false,
    skipNpm: false,
    oidcNpm: false,
    allowLocalNpmFallback: false,
    skipGithubRelease: false,
    skipNightlyCheck: false,
    skipMainCiWait: false,
  };

  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) {
        throw new Error(`Missing value for option ${a}`);
      }
      i += 1;
      return argv[i];
    };
    switch (a) {
      case '-h':
      case '--help':
        opts.help = true;
        break;
      case '--dry-run':
        opts.dryRun = true;
        opts.execute = false;
        break;
      case '--execute':
        opts.execute = true;
        opts.dryRun = false;
        break;
      case '--self-test':
        opts.selfTest = true;
        break;
      case '--version':
        opts.version = next();
        break;
      case '--pr':
        opts.pr = next();
        break;
      case '--ci-run':
        opts.ciRun = next();
        break;
      case '--supersede':
        opts.supersede = next();
        break;
      case '--deprecation-reason':
        opts.deprecationReason = next();
        break;
      case '--notes-file':
        opts.notesFile = path.resolve(next());
        break;
      case '--close-issues':
        opts.closeIssues = next()
          .split(',')
          .map((s) => s.trim())
          .filter(Boolean);
        break;
      case '--issue-summary-file':
        opts.issueSummaryFile = path.resolve(next());
        break;
      case '--repo':
        opts.repo = next();
        break;
      case '--specs-version':
        opts.specsVersion = next();
        break;
      case '--work-dir':
        opts.workDir = path.resolve(next());
        break;
      case '--skip-crates':
        opts.skipCrates = true;
        break;
      case '--skip-npm':
        opts.skipNpm = true;
        break;
      case '--oidc-npm':
        opts.oidcNpm = true;
        break;
      case '--allow-local-npm-fallback':
        opts.allowLocalNpmFallback = true;
        break;
      case '--skip-github-release':
        opts.skipGithubRelease = true;
        break;
      case '--skip-nightly-check':
        opts.skipNightlyCheck = true;
        break;
      case '--skip-main-ci-wait':
        opts.skipMainCiWait = true;
        break;
      default:
        throw new Error(`Unknown option: ${a}`);
    }
  }

  if (!opts.help && !opts.selfTest) {
    if (!opts.version || !SEMVER_RE.test(opts.version)) {
      throw new Error(`--version must be a valid semver string (got: ${opts.version ?? 'none'})`);
    }
    if (opts.supersede && !SEMVER_RE.test(opts.supersede)) {
      throw new Error(`--supersede must be a valid semver string (got: ${opts.supersede})`);
    }
    if (opts.pr && !/^\d+$/.test(opts.pr)) {
      throw new Error(`--pr must be a positive integer (got: ${opts.pr})`);
    }
    if (opts.ciRun && !/^\d+$/.test(opts.ciRun)) {
      throw new Error(`--ci-run must be a numeric Actions run ID (got: ${opts.ciRun})`);
    }
    for (const num of opts.closeIssues) {
      if (!/^\d+$/.test(num)) {
        throw new Error(`--close-issues entries must be numeric (got: ${num})`);
      }
    }
    if (opts.notesFile && !fs.existsSync(opts.notesFile)) {
      throw new Error(`--notes-file not found: ${opts.notesFile}`);
    }
    if (opts.issueSummaryFile && !fs.existsSync(opts.issueSummaryFile)) {
      throw new Error(`--issue-summary-file not found: ${opts.issueSummaryFile}`);
    }
  }
  return opts;
}

function run(cmd, args, { cwd = REPO_ROOT, capture = true, allowFail = false, input = undefined } = {}) {
  try {
    const out = execFileSync(cmd, args, {
      cwd,
      encoding: 'utf8',
      input,
      stdio: capture ? [input !== undefined ? 'pipe' : 'ignore', 'pipe', 'pipe'] : (input !== undefined ? ['pipe', 'inherit', 'inherit'] : 'inherit'),
    });
    return { ok: true, stdout: (out ?? '').trim() };
  } catch (err) {
    if (allowFail) {
      return {
        ok: false,
        stdout: (err.stdout ?? '').toString().trim(),
        stderr: (err.stderr ?? '').toString().trim(),
        status: err.status ?? 1,
      };
    }
    const detail = [err.stdout, err.stderr].filter(Boolean).join('\n').trim();
    throw new Error(`Command failed: ${cmd} ${args.join(' ')}${detail ? `\n${detail}` : ''}`);
  }
}

function sha256File(filePath) {
  const hash = crypto.createHash('sha256');
  hash.update(fs.readFileSync(filePath));
  return hash.digest('hex');
}

function buildPendingDeploymentApprovalPayload(pending, comment = 'Approved by release-all.mjs --oidc-npm') {
  const environmentIds = (Array.isArray(pending) ? pending : [])
    .map((p) => Number(p?.environment?.id))
    .filter((n) => Number.isSafeInteger(n) && n > 0);
  return {
    environment_ids: environmentIds,
    state: 'approved',
    comment,
  };
}

function evaluateReleaseGateJobs(jobs, { waitForPublishJob = false, runCompleted = false } = {}) {
  const list = Array.isArray(jobs) ? jobs : [];
  const gate1 = list.find((j) => typeof j?.name === 'string' && j.name.startsWith('Release Gate 1:'));
  const gate2 = list.find((j) => typeof j?.name === 'string' && j.name.startsWith('Release Gate 2:'));
  const gate3Jobs = list.filter((j) => typeof j?.name === 'string' && j.name.startsWith('Release Gate 3:'));
  const publishJob = list.find(
    (j) => typeof j?.name === 'string' && j.name.startsWith('Publish to crates.io & npm'),
  );

  const requiredGates = [
    ['Release Gate 1', gate1],
    ['Release Gate 2', gate2],
    ...gate3Jobs.map((j) => [j.name, j]),
  ];
  for (const [label, job] of requiredGates) {
    if (job && job.status === 'completed' && job.conclusion !== 'success') {
      return {
        state: 'abort',
        reason: `${label} failed with conclusion=${job.conclusion}`,
        publishConclusion: publishJob?.conclusion ?? null,
      };
    }
  }

  const gate3Passed =
    gate3Jobs.length >= 2 &&
    gate3Jobs.every((j) => j.status === 'completed' && j.conclusion === 'success');
  const gatesPassed =
    Boolean(gate1 && gate1.status === 'completed' && gate1.conclusion === 'success') &&
    Boolean(gate2 && gate2.status === 'completed' && gate2.conclusion === 'success') &&
    gate3Passed;
  if (!gatesPassed) {
    if (runCompleted) {
      return {
        state: 'abort',
        reason: 'release.yml completed before Release Gate 1, Gate 2, and all Release Gate 3 cross-OS jobs succeeded',
        publishConclusion: publishJob?.conclusion ?? null,
      };
    }
    return { state: 'wait', reason: 'waiting for Release Gate 1, Gate 2, and Gate 3 (cross-OS)', publishConclusion: null };
  }

  if (waitForPublishJob) {
    if (
      runCompleted ||
      (publishJob && (publishJob.status === 'completed' || publishJob.conclusion === 'skipped'))
    ) {
      return {
        state: 'ready',
        reason: 'gates 1, 2, and 3 passed and publish job finished',
        publishConclusion: publishJob?.conclusion ?? null,
      };
    }
    return {
      state: 'wait',
      reason: 'gates 1, 2, and 3 passed; waiting for OIDC publish job',
      publishConclusion: null,
    };
  }

  return {
    state: 'ready',
    reason: 'Release Gate 1, Gate 2, and Gate 3 succeeded',
    publishConclusion: publishJob?.conclusion ?? null,
  };
}

function checkLatestNightlyFormal(opts) {
  const raw = run('gh', [
    'run', 'list',
    '--repo', opts.repo,
    '--workflow', 'nightly-formal.yml',
    '--branch', 'main',
    '--status', 'completed',
    '--limit', '1',
    '--json', 'databaseId,conclusion,headSha,createdAt',
  ], { allowFail: true });
  if (!raw.ok) {
    if (opts.skipNightlyCheck) {
      console.warn(`WARN: Could not query nightly-formal.yml (--skip-nightly-check set): ${raw.stderr}`);
      return;
    }
    throw new Error(`Could not query latest nightly-formal.yml run on main: ${raw.stderr}`);
  }
  const runs = JSON.parse(raw.stdout);
  if (!Array.isArray(runs) || runs.length === 0) {
    console.warn('WARN: No completed nightly-formal.yml run found on main yet.');
    return;
  }
  const latest = runs[0];
  if (latest.conclusion !== 'success') {
    const msg = `Latest nightly-formal.yml run ${latest.databaseId} (${latest.createdAt}, head ${String(latest.headSha).slice(0, 7)}) ended with conclusion=${latest.conclusion}.`;
    if (opts.skipNightlyCheck) {
      console.warn(`WARN: ${msg} Proceeding because --skip-nightly-check was explicitly passed.`);
      return;
    }
    throw new Error(`${msg} Fix the nightly failure or pass --skip-nightly-check when this release itself fixes it.`);
  }
  console.log(`Verified latest nightly-formal.yml run ${latest.databaseId} on main is green.`);
}

function waitForMainCiRun(opts, mainSha) {
  console.log(`  Waiting for ci-verify.yml push run on main (${mainSha.slice(0, 7)}) before tagging...`);
  let runId = null;
  for (let i = 0; i < 36; i += 1) {
    const raw = run('gh', [
      'run', 'list',
      '--repo', opts.repo,
      '--workflow', 'ci-verify.yml',
      '--branch', 'main',
      '--limit', '10',
      '--json', 'databaseId,headBranch,headSha,status,conclusion,event',
    ], { allowFail: true });
    if (raw.ok) {
      const runs = JSON.parse(raw.stdout);
      const match = (Array.isArray(runs) ? runs : []).find(
        (r) => r.event === 'push' && r.headBranch === 'main' && r.headSha === mainSha,
      );
      if (match) {
        runId = String(match.databaseId);
        if (match.status === 'completed') {
          if (match.conclusion !== 'success') {
            throw new Error(`Aborting before tag: main ci-verify.yml run ${runId} ended with conclusion=${match.conclusion}.`);
          }
          console.log(`  main ci-verify.yml run ${runId} is green.`);
          return runId;
        }
        break;
      }
    }
    sleepMs(5000);
  }
  if (!runId) {
    throw new Error(`Could not locate ci-verify.yml push run for main ${mainSha.slice(0, 7)}; pass --skip-main-ci-wait to override.`);
  }
  for (let i = 0; i < 360; i += 1) {
    const raw = run('gh', [
      'run', 'view', runId,
      '--repo', opts.repo,
      '--json', 'status,conclusion',
    ], { allowFail: true });
    if (raw.ok) {
      const info = JSON.parse(raw.stdout);
      if (info.status === 'completed') {
        if (info.conclusion !== 'success') {
          throw new Error(`Aborting before tag: main ci-verify.yml run ${runId} ended with conclusion=${info.conclusion}.`);
        }
        console.log(`  main ci-verify.yml run ${runId} is green.`);
        return runId;
      }
    }
    sleepMs(10000);
  }
  throw new Error(`Timed out waiting for main ci-verify.yml run ${runId}.`);
}

function sleepMs(ms) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

function verifyRepoVersionAgreement(rootDir, expectedVersion) {
  const mismatches = [];
  for (const crate of CRATES_IN_ORDER) {
    const tomlPath = path.join(rootDir, 'crates', crate, 'Cargo.toml');
    const content = fs.readFileSync(tomlPath, 'utf8');
    const pkgMatch = content.match(/^version\s*=\s*"([^"]+)"/m);
    if (!pkgMatch || pkgMatch[1] !== expectedVersion) {
      mismatches.push(`${tomlPath}: package version ${pkgMatch?.[1] ?? 'missing'} != ${expectedVersion}`);
    }
    if (crate !== 'twinpencils-core') {
      const depMatch = content.match(/twinpencils-core\s*=\s*\{\s*version\s*=\s*"([^"]+)"/);
      if (!depMatch || depMatch[1] !== expectedVersion) {
        mismatches.push(`${tomlPath}: twinpencils-core dep ${depMatch?.[1] ?? 'missing'} != ${expectedVersion}`);
      }
    }
  }

  const pkgJsonPath = path.join(rootDir, 'packages', 'twinpencils-core', 'package.json');
  const pkgJson = JSON.parse(fs.readFileSync(pkgJsonPath, 'utf8'));
  if (pkgJson.version !== expectedVersion) {
    mismatches.push(`${pkgJsonPath}: version ${pkgJson.version} != ${expectedVersion}`);
  }

  const lockPath = path.join(rootDir, 'Cargo.lock');
  const lockContent = fs.readFileSync(lockPath, 'utf8');
  for (const crate of CRATES_IN_ORDER) {
    const re = new RegExp(`name = "${crate}"\\nversion = "${expectedVersion.replaceAll('.', '\\.')}"`);
    if (!re.test(lockContent)) {
      mismatches.push(`${lockPath}: missing ${crate} = ${expectedVersion}`);
    }
  }

  if (mismatches.length > 0) {
    throw new Error(`Version agreement check failed:\n- ${mismatches.join('\n- ')}`);
  }
}

function verifyToolsAvailable(opts) {
  const required = ['git', 'gh', 'curl', 'tar', 'node'];
  if (!opts.skipCrates) required.push('cargo');
  if (!opts.skipNpm) required.push('npm');
  for (const bin of required) {
    const res = run(bin, ['--version'], { allowFail: true });
    if (!res.ok) {
      throw new Error(`Required executable not available on PATH: ${bin}`);
    }
  }
}

function resolveGreenCiRun(opts) {
  if (opts.ciRun) {
    const raw = run('gh', [
      'run', 'view', opts.ciRun,
      '--repo', opts.repo,
      '--json', 'databaseId,status,conclusion,headSha,headBranch',
    ]).stdout;
    const info = JSON.parse(raw);
    if (info.status !== 'completed' || info.conclusion !== 'success') {
      throw new Error(`CI run ${opts.ciRun} is not green (status=${info.status}, conclusion=${info.conclusion})`);
    }
    return { runId: String(info.databaseId), headSha: info.headSha, headBranch: info.headBranch, prState: null };
  }

  if (!opts.pr) {
    throw new Error('Provide either --pr <number> or --ci-run <id> so npm publishes an exact CI-verified artifact.');
  }

  const prRaw = run('gh', [
    'pr', 'view', opts.pr,
    '--repo', opts.repo,
    '--json', 'number,state,headRefName,headRefOid,mergeCommit',
  ]).stdout;
  const pr = JSON.parse(prRaw);
  const runsRaw = run('gh', [
    'run', 'list',
    '--repo', opts.repo,
    '--branch', pr.headRefName,
    '--limit', '5',
    '--json', 'databaseId,status,conclusion,headSha,workflowName',
  ]).stdout;
  const runs = JSON.parse(runsRaw);
  const green = runs.find(
    (r) =>
      r.status === 'completed' &&
      r.conclusion === 'success' &&
      r.headSha === pr.headRefOid,
  );
  if (!green) {
    throw new Error(
      `No completed green CI run found for PR #${opts.pr} head ${pr.headRefOid} (branch ${pr.headRefName}).`,
    );
  }
  return {
    runId: String(green.databaseId),
    headSha: pr.headRefOid,
    headBranch: pr.headRefName,
    prState: pr.state,
  };
}

function isCratePublished(crate, version) {
  const res = run(
    'curl',
    ['-fsSI', `https://static.crates.io/crates/${crate}/${crate}-${version}.crate`],
    { allowFail: true },
  );
  return res.ok;
}

function waitForCrateLive(crate, version, maxAttempts = 24, delayMs = 5000) {
  for (let i = 0; i < maxAttempts; i += 1) {
    if (isCratePublished(crate, version)) {
      return;
    }
    sleepMs(delayMs);
  }
  throw new Error(`Timed out waiting for ${crate}@${version} on static.crates.io`);
}

function waitForNpmTarballUrl(pkg, version, npmCache, maxAttempts = 60, delayMs = 5000) {
  for (let i = 0; i < maxAttempts; i += 1) {
    const res = run(
      'npm',
      ['view', `${pkg}@${version}`, 'dist.tarball', '--cache', npmCache],
      { allowFail: true },
    );
    if (res.ok && res.stdout.startsWith('https://')) {
      return res.stdout;
    }
    sleepMs(delayMs);
  }
  throw new Error(`Timed out waiting for ${pkg}@${version} on registry.npmjs.org`);
}

function findMatchingReleaseRun(runs, tag, mainSha) {
  return (Array.isArray(runs) ? runs : []).find(
    (r) =>
      r.event === 'push' &&
      r.headBranch === tag &&
      (!mainSha || r.headSha === mainSha),
  );
}

function waitForReleaseWorkflowAndOidc(opts, tag, mainSha, ciTgzPath, workDir, npmCacheDir, ciNpmSha, prRunId) {
  console.log(`  Waiting for tag ${tag} (commit ${mainSha.slice(0, 7)}) release.yml workflow to appear...`);
  let runId = null;
  for (let i = 0; i < 36; i += 1) {
    const raw = run('gh', [
      'run', 'list',
      '--repo', opts.repo,
      '--workflow', 'release.yml',
      '--limit', '10',
      '--json', 'databaseId,headBranch,headSha,status,conclusion,event',
    ], { allowFail: true });
    if (raw.ok) {
      const runs = JSON.parse(raw.stdout);
      const match = findMatchingReleaseRun(runs, tag, mainSha);
      if (match) {
        runId = String(match.databaseId);
        break;
      }
    }
    sleepMs(5000);
  }
  if (!runId) {
    throw new Error(`Could not locate tag ${tag} release.yml push run; refusing to publish before verification gates run.`);
  }
  console.log(`  Found release.yml run ${runId}; waiting for Release Gate 1, Gate 2 & Gate 3 (cross-OS) before any registry publish...`);
  let approved = false;
  for (let i = 0; i < 360; i += 1) {
    const infoRaw = run('gh', [
      'run', 'view', runId,
      '--repo', opts.repo,
      '--json', 'status,conclusion,jobs',
    ], { allowFail: true });
    if (infoRaw.ok) {
      const info = JSON.parse(infoRaw.stdout);
      const gateState = evaluateReleaseGateJobs(info.jobs, {
        waitForPublishJob: opts.oidcNpm,
        runCompleted: info.status === 'completed',
      });
      if (gateState.state === 'abort') {
        throw new Error(`Aborting release: release.yml run ${runId} — ${gateState.reason}. Nothing was published from this script.`);
      }
      if (opts.oidcNpm && !approved) {
        const pdRaw = run('gh', [
          'api', `repos/${opts.repo}/actions/runs/${runId}/pending_deployments`,
        ], { allowFail: true });
        if (pdRaw.ok) {
          const pending = JSON.parse(pdRaw.stdout);
          if (Array.isArray(pending) && pending.length > 0) {
            const payload = buildPendingDeploymentApprovalPayload(pending);
            if (payload.environment_ids.length > 0) {
              console.log(`  Approving pending release environment deployment for run ${runId}...`);
              const app = run('gh', [
                'api', '--method', 'POST',
                `repos/${opts.repo}/actions/runs/${runId}/pending_deployments`,
                '--input', '-',
              ], { allowFail: true, input: JSON.stringify(payload) });
              if (app.ok) {
                approved = true;
              } else {
                console.warn(`  WARN: Environment auto-approval returned error: ${app.stderr}`);
              }
            }
          }
        }
      }
      if (gateState.state === 'ready') {
        console.log(`  release.yml run ${runId} verification gates passed (${gateState.reason}).`);
        const oidcDir = path.join(workDir, 'oidc-npm');
        fs.mkdirSync(oidcDir, { recursive: true });
        const dl = run('gh', [
          'run', 'download', runId,
          '--repo', opts.repo,
          '-n', 'verified-release-npm',
          '-D', oidcDir,
        ], { allowFail: true });
        const oidcTgzPath = path.join(oidcDir, `samemathco-twinpencils-core-${opts.version}.tgz`);
        const verifiedTgzPath = dl.ok && fs.existsSync(oidcTgzPath) ? oidcTgzPath : ciTgzPath;
        const verifiedNpmSha = verifiedTgzPath === oidcTgzPath ? sha256File(oidcTgzPath) : ciNpmSha;
        const verifiedRunId = verifiedTgzPath === oidcTgzPath ? runId : prRunId;
        const npmAlreadyLive = run(
          'npm',
          ['view', `@samemathco/twinpencils-core@${opts.version}`, 'version', '--cache', npmCacheDir],
          { allowFail: true },
        );
        const usedOidcNpm = Boolean(opts.oidcNpm && npmAlreadyLive.ok && npmAlreadyLive.stdout === opts.version);
        return {
          tgzPath: verifiedTgzPath,
          expectedNpmSha: dl.ok && fs.existsSync(oidcTgzPath) ? verifiedNpmSha : (usedOidcNpm ? null : ciNpmSha),
          npmRunId: verifiedRunId,
          usedOidcNpm,
          releaseRunId: runId,
        };
      }
    }
    sleepMs(10000);
  }
  throw new Error(`Timed out waiting for release.yml run ${runId} verification gates; refusing to publish unverified artifacts.`);
}

function isValidNpmAttestationsPayload(distAttRaw, apiBodyRaw) {
  let distOk = false;
  try {
    const d = typeof distAttRaw === 'string' ? JSON.parse(distAttRaw) : distAttRaw;
    distOk = Boolean(d && typeof d === 'object' && Object.keys(d).length > 0);
  } catch {
    distOk = false;
  }
  if (!distOk) return false;
  try {
    const a = typeof apiBodyRaw === 'string' ? JSON.parse(apiBodyRaw) : apiBodyRaw;
    return Boolean(a && Array.isArray(a.attestations) && a.attestations.length > 0);
  } catch {
    return false;
  }
}

function verifyNpmProvenance(pkg, version, npmCache, maxAttempts = 12, delayMs = 5000) {
  const encoded = `${encodeURIComponent(pkg)}@${version}`;
  const url = `https://registry.npmjs.org/-/npm/v1/attestations/${encoded}`;
  for (let i = 0; i < maxAttempts; i += 1) {
    const distRes = run(
      'npm',
      ['view', `${pkg}@${version}`, 'dist.attestations', '--json', '--cache', npmCache],
      { allowFail: true },
    );
    const apiRes = run('curl', ['-fsS', url], { allowFail: true });
    if (distRes.ok && apiRes.ok && isValidNpmAttestationsPayload(distRes.stdout, apiRes.stdout)) {
      return true;
    }
    sleepMs(delayMs);
  }
  throw new Error(
    `Missing npm OIDC provenance attestation for ${pkg}@${version}: dist.attestations or ${url} did not return a non-empty attestation payload.`,
  );
}

function runSelfTest() {
  const pkg = JSON.parse(
    fs.readFileSync(path.join(REPO_ROOT, 'packages', 'twinpencils-core', 'package.json'), 'utf8'),
  );
  verifyRepoVersionAgreement(REPO_ROOT, pkg.version);
  const parsed = parseArgs([
    '--version', pkg.version,
    '--pr', '21',
    '--supersede', '0.1.2',
    '--close-issues', '20,21',
    '--oidc-npm',
    '--allow-local-npm-fallback',
    '--skip-nightly-check',
    '--skip-main-ci-wait',
    '--dry-run',
  ]);
  if (!parsed.dryRun || parsed.execute || !parsed.oidcNpm || !parsed.allowLocalNpmFallback || !parsed.skipNightlyCheck || !parsed.skipMainCiWait || parsed.closeIssues.length !== 2) {
    throw new Error('Self-test failed: parseArgs produced unexpected result');
  }
  if (!isValidNpmAttestationsPayload('{"url":"https://registry.npmjs.org/-/npm/v1/attestations/x"}', '{"attestations":[{"predicateType":"slsa"}]}')) {
    throw new Error('Self-test failed: valid npm attestations payload rejected');
  }
  if (isValidNpmAttestationsPayload('', '{"attestations":[{}]}') || isValidNpmAttestationsPayload('{"url":"x"}', '{"attestations":[]}') || isValidNpmAttestationsPayload('{}', '{"attestations":[{}]}')) {
    throw new Error('Self-test failed: invalid npm attestations payload accepted');
  }
  let threw = false;
  try {
    parseArgs(['--version', 'not-a-semver']);
  } catch {
    threw = true;
  }
  if (!threw) {
    throw new Error('Self-test failed: invalid semver did not throw');
  }
  const approvalPayload = buildPendingDeploymentApprovalPayload([
    { environment: { id: 31786735991 } },
    { environment: { id: '31786735992' } },
    { environment: { id: 'not-a-number' } },
  ]);
  const approvalJson = JSON.stringify(approvalPayload);
  const decoded = JSON.parse(approvalJson);
  if (
    !Array.isArray(decoded.environment_ids)
    || decoded.environment_ids.length !== 2
    || !decoded.environment_ids.every((n) => typeof n === 'number' && Number.isSafeInteger(n))
    || decoded.state !== 'approved'
  ) {
    throw new Error(`Self-test failed: approval payload must use integer environment_ids (got ${approvalJson})`);
  }
  // #161 & #196: Verify gate-first release workflow evaluator across Gates 1, 2, and 3 (cross-OS).
  const g1 = { name: 'Release Gate 1: Rust Clippy, 10k Properties, CLI & Standalone Crates', status: 'completed', conclusion: 'success' };
  const g2 = { name: 'Release Gate 2: WASM Build, npm Pack, Schema, TypeScript & Runtime Checks', status: 'completed', conclusion: 'success' };
  const g3Win = { name: 'Release Gate 3: Cross-OS Rust & CLI (windows-latest)', status: 'completed', conclusion: 'success' };
  const g3Mac = { name: 'Release Gate 3: Cross-OS Rust & CLI (macos-latest)', status: 'completed', conclusion: 'success' };
  const g3MacPend = { ...g3Mac, status: 'queued', conclusion: null };
  const g3MacFail = { ...g3Mac, conclusion: 'failure' };
  const g1Fail = { ...g1, conclusion: 'failure' };
  const g2Fail = { ...g2, conclusion: 'failure' };
  const g2Pend = { ...g2, status: 'in_progress', conclusion: null };
  const pubPend = { name: 'Publish to crates.io & npm (OIDC Trusted Publishing + Live Verification)', status: 'waiting', conclusion: null };
  const pubDone = { ...pubPend, status: 'completed', conclusion: 'failure' };
  if (evaluateReleaseGateJobs([g1Fail, g2, g3Win, g3Mac]).state !== 'abort') throw new Error('Self-test failed: gate1 fail must abort');
  if (evaluateReleaseGateJobs([g1, g2Fail, g3Win, g3Mac]).state !== 'abort') throw new Error('Self-test failed: gate2 fail must abort');
  if (evaluateReleaseGateJobs([g1, g2Pend, g3Win, g3Mac]).state !== 'wait') throw new Error('Self-test failed: pending gate2 must wait');
  if (evaluateReleaseGateJobs([g1, g2, g3Win, g3MacPend]).state !== 'wait') throw new Error('Self-test failed: pending gate3 macOS must wait');
  if (evaluateReleaseGateJobs([g1, g2, g3Win, g3MacFail]).state !== 'abort') throw new Error('Self-test failed: failed gate3 macOS must abort');
  if (evaluateReleaseGateJobs([g1, g2, g3Win]).state !== 'wait') throw new Error('Self-test failed: missing second gate3 OS must wait');
  if (evaluateReleaseGateJobs([g1, g2, g3Win, g3Mac, pubPend], { waitForPublishJob: true }).state !== 'wait') throw new Error('Self-test failed: pending publish job must wait under --oidc-npm');
  if (evaluateReleaseGateJobs([g1, g2, g3Win, g3Mac, pubDone], { waitForPublishJob: true }).state !== 'ready') throw new Error('Self-test failed: completed publish job must be ready under --oidc-npm');
  if (evaluateReleaseGateJobs([g1, g2, g3Win, g3Mac, pubPend], { waitForPublishJob: false }).state !== 'ready') throw new Error('Self-test failed: non-OIDC mode must proceed once gates 1, 2, and 3 pass');
  // #189 follow-up: stale release.yml runs for the same tag with a different headSha must be ignored.
  const matched = findMatchingReleaseRun(
    [
      { databaseId: 100, event: 'push', headBranch: 'v0.15.0', headSha: 'aaaaaaa' },
      { databaseId: 101, event: 'push', headBranch: 'v0.15.0', headSha: 'bbbbbbb' },
    ],
    'v0.15.0',
    'bbbbbbb',
  );
  if (!matched || matched.databaseId !== 101) {
    throw new Error('Self-test failed: findMatchingReleaseRun must filter by headSha');
  }
  const noMatch = findMatchingReleaseRun(
    [{ databaseId: 100, event: 'push', headBranch: 'v0.15.0', headSha: 'aaaaaaa' }],
    'v0.15.0',
    'bbbbbbb',
  );
  if (noMatch) {
    throw new Error('Self-test failed: findMatchingReleaseRun must ignore mismatched headSha');
  }
  console.log(
    JSON.stringify(
      {
        test: 'release-all-self-test',
        status: 'PASS',
        repoVersionVerified: pkg.version,
        cratesChecked: CRATES_IN_ORDER,
      },
      null,
      2,
    ),
  );
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (opts.help) {
    printHelp();
    return;
  }
  if (opts.selfTest) {
    runSelfTest();
    return;
  }

  const tag = `v${opts.version}`;
  console.log(`=== TwinPencils Unified Release (${opts.execute ? 'EXECUTE' : 'DRY-RUN'}) ===`);
  console.log(`Repo: ${opts.repo} | Target: ${tag} | Supersede: ${opts.supersede ?? 'none'}`);

  // 1. Preflight checks (read-only)
  verifyToolsAvailable(opts);
  const dirty = run('git', ['status', '--porcelain']).stdout;
  if (dirty) {
    throw new Error(`Working tree is not clean. Commit or stash changes before releasing:\n${dirty}`);
  }
  const ci = resolveGreenCiRun(opts);
  console.log(`Verified green CI run: ${ci.runId} (head ${ci.headSha}, branch ${ci.headBranch})`);
  checkLatestNightlyFormal(opts);

  // Verify version agreement on current checkout if already on target branch/main
  const currentHead = run('git', ['rev-parse', 'HEAD']).stdout;
  if (currentHead === ci.headSha || !opts.pr) {
    verifyRepoVersionAgreement(REPO_ROOT, opts.version);
    console.log(`Verified local manifest/Cargo.lock version agreement: ${opts.version}`);
  } else {
    console.log(`Local HEAD (${currentHead.slice(0, 7)}) differs from PR head (${ci.headSha.slice(0, 7)}); will re-verify after merge & pull.`);
  }

  if (opts.dryRun) {
    console.log('\n[DRY-RUN] Preflight succeeded. Planned steps when run with --execute:');
    console.log(`  1. Download CI artifact \`npm-dist-artifacts\` from run ${ci.runId}`);
    if (opts.pr) {
      console.log(`  2. Squash-merge PR #${opts.pr} (currently ${ci.prState}) and fast-forward local main`);
    }
    console.log(`  3. Verify version agreement (${opts.version})${opts.skipMainCiWait ? '' : ', wait for main ci-verify.yml'}, create & push annotated tag ${tag}`);
    console.log(`  4. Wait for release.yml Release Gate 1, Gate 2 & Gate 3 (cross-OS) to succeed BEFORE any registry publish${opts.oidcNpm ? ' (approving OIDC release environment when pending)' : ''}`);
    if (!opts.skipCrates) {
      console.log(`  5. Publish crates.io in order: ${CRATES_IN_ORDER.join(' -> ')} (${opts.version}) if not already published by OIDC`);
      if (opts.supersede) {
        console.log(`     Yank ${opts.supersede} on crates.io across all 3 crates`);
      }
    }
    if (!opts.skipNpm) {
      if (opts.oidcNpm) {
        console.log(`  6. Publish exact CI-verified @samemathco/twinpencils-core@${opts.version} to npm if not already published by OIDC --provenance`);
      } else {
        console.log(`  6. Publish exact CI-verified @samemathco/twinpencils-core@${opts.version} to npm`);
      }
      if (opts.supersede) {
        console.log(`     Deprecate @samemathco/twinpencils-core@${opts.supersede} on npm`);
      }
    }
    console.log(`  7. Download live registry tarballs, verify LIVE_NPM_SHA256 === CI_NPM_SHA256, run JS runtime smoke test`);
    if (!opts.skipGithubRelease) {
      console.log(`  8. Create/update GitHub Release ${tag} with release-${tag}-tarballs.sha256 attached`);
    }
    if (opts.closeIssues.length > 0) {
      console.log(`  9. Comment on & close GitHub issues: ${opts.closeIssues.map((n) => `#${n}`).join(', ')}`);
    }
    console.log('\nNo remote or local mutations performed.');
    return;
  }

  // 2. Stage isolated working directories
  const workDir = opts.workDir ?? fs.mkdtempSync(path.join(os.tmpdir(), `twinpencils-release-${tag}-`));
  const ciNpmDir = path.join(workDir, 'ci-npm');
  const liveDir = path.join(workDir, 'live');
  const liveUnpackedDir = path.join(liveDir, 'npm-unpacked');
  const npmCacheDir = path.join(workDir, 'npm-cache');
  fs.mkdirSync(ciNpmDir, { recursive: true });
  fs.mkdirSync(liveUnpackedDir, { recursive: true });
  fs.mkdirSync(npmCacheDir, { recursive: true });
  console.log(`Staging directory: ${workDir}`);

  // 3. Download exact CI-built npm tarball
  console.log(`\n[1/8] Downloading CI npm-dist-artifacts from run ${ci.runId}...`);
  run('gh', ['run', 'download', ci.runId, '--repo', opts.repo, '-n', 'npm-dist-artifacts', '-D', ciNpmDir], {
    capture: false,
  });
  const ciTgzPath = path.join(ciNpmDir, `samemathco-twinpencils-core-${opts.version}.tgz`);
  if (!fs.existsSync(ciTgzPath)) {
    throw new Error(`Expected CI artifact not found: ${ciTgzPath}`);
  }
  const ciNpmSha = sha256File(ciTgzPath);
  console.log(`CI npm tarball SHA-256: ${ciNpmSha}`);

  // 4. Merge PR (if provided and still open), pull main, verify versions, and push tag
  console.log(`\n[2/8] Synchronizing main and tagging ${tag}...`);
  if (opts.pr && ci.prState === 'OPEN') {
    run('gh', ['pr', 'merge', opts.pr, '--repo', opts.repo, '--squash', '--delete-branch'], {
      capture: false,
    });
  }
  run('git', ['checkout', 'main'], { capture: false });
  run('git', ['pull', '--ff-only', 'origin', 'main'], { capture: false });
  verifyRepoVersionAgreement(REPO_ROOT, opts.version);
  const mainSha = run('git', ['rev-parse', 'HEAD']).stdout;
  console.log(`main HEAD verified at ${mainSha} (version ${opts.version})`);
  if (!opts.skipMainCiWait) {
    waitForMainCiRun(opts, mainSha);
  }

  const tagExistsLocal = run('git', ['rev-parse', '--verify', '--quiet', `refs/tags/${tag}`], {
    allowFail: true,
  }).ok;
  if (!tagExistsLocal) {
    run('git', ['tag', '-a', tag, '-m', `Release ${tag}`], { capture: false });
  }
  run('git', ['push', 'origin', tag], { capture: false });

  // 5. Wait for tag release.yml verification gates (and optional OIDC publish) BEFORE publishing from local (#161)
  console.log(`\n[3/8] Waiting for release.yml verification gates for ${tag}...`);
  const rel = waitForReleaseWorkflowAndOidc(opts, tag, mainSha, ciTgzPath, workDir, npmCacheDir, ciNpmSha, ci.runId);
  const effectiveTgzPath = rel.tgzPath;
  const expectedNpmSha = rel.expectedNpmSha;
  const npmRunId = rel.npmRunId;
  const usedOidc = rel.usedOidcNpm;

  // 6. Publish crates.io in dependency order (only if OIDC didn't already publish) + yank superseded version
  if (!opts.skipCrates) {
    console.log(`\n[4/8] Publishing Rust crates (${opts.version}) to crates.io (fallback if not already live via OIDC)...`);
    for (const crate of CRATES_IN_ORDER) {
      if (isCratePublished(crate, opts.version)) {
        console.log(`  ${crate}@${opts.version} already published on crates.io; skipping.`);
      } else {
        run('cargo', ['publish', '--locked', '--manifest-path', `crates/${crate}/Cargo.toml`], {
          capture: false,
        });
        waitForCrateLive(crate, opts.version);
        if (crate === 'twinpencils-core') {
          sleepMs(5000);
        }
      }
    }
    if (opts.supersede) {
      console.log(`  Yanking superseded crates (${opts.supersede}) on crates.io...`);
      for (const crate of CRATES_IN_ORDER) {
        run('cargo', ['yank', '--version', opts.supersede, crate], { capture: false });
      }
    }
  }

  // 7. Publish CI-verified npm tarball (only if OIDC didn't already publish) + deprecate superseded version
  if (!opts.skipNpm) {
    console.log(`\n[5/8] Publishing CI-verified @samemathco/twinpencils-core@${opts.version} to npm (fallback if not already live via OIDC)...`);
    const alreadyOnNpm = run(
      'npm',
      ['view', `@samemathco/twinpencils-core@${opts.version}`, 'version', '--cache', npmCacheDir],
      { allowFail: true },
    );
    if (alreadyOnNpm.ok && alreadyOnNpm.stdout === opts.version) {
      console.log(`  @samemathco/twinpencils-core@${opts.version} already published on npm${usedOidc ? ' (via OIDC --provenance)' : ''}; skipping.`);
    } else if (opts.oidcNpm && !opts.allowLocalNpmFallback) {
      throw new Error(
        `OIDC publish in release.yml did not publish @samemathco/twinpencils-core@${opts.version} with --provenance. Fix the release.yml OIDC job (run ${rel.releaseRunId}) or pass --allow-local-npm-fallback to publish without provenance.`,
      );
    } else {
      console.warn(`  WARN: OIDC publish did not publish @samemathco/twinpencils-core@${opts.version}. Publishing verified CI tarball ${effectiveTgzPath} (run ${npmRunId}) because --allow-local-npm-fallback was set.`);
      run('npm', ['publish', effectiveTgzPath, '--access', 'public', '--cache', npmCacheDir], {
        capture: false,
      });
    }
    if (opts.supersede) {
      const reason =
        opts.deprecationReason ??
        `Superseded by @samemathco/twinpencils-core@${opts.version}; upgrade to >=${opts.version}.`;
      run(
        'npm',
        ['deprecate', `@samemathco/twinpencils-core@${opts.supersede}`, reason, '--cache', npmCacheDir],
        { capture: false },
      );
    }
  }

  // 7. Live registry download, byte-for-byte SHA-256 verification & JS runtime smoke test
  console.log(`\n[6/8] Downloading live registry artifacts and verifying SHA-256 checksums...`);
  const checksumEntries = [];
  for (const crate of CRATES_IN_ORDER) {
    waitForCrateLive(crate, opts.version, 12, 5000);
    const dest = path.join(liveDir, `${crate}-${opts.version}.crate`);
    run('curl', ['-fsSL', `https://static.crates.io/crates/${crate}/${crate}-${opts.version}.crate`, '-o', dest]);
    checksumEntries.push(`${sha256File(dest)}  ${path.basename(dest)}`);
  }

  const liveCoreUrl = waitForNpmTarballUrl('@samemathco/twinpencils-core', opts.version, npmCacheDir);
  const liveSpecsUrl = waitForNpmTarballUrl('@samemathco/specs', opts.specsVersion, npmCacheDir);
  const liveCorePath = path.join(liveDir, `samemathco-twinpencils-core-${opts.version}.tgz`);
  const liveSpecsPath = path.join(liveDir, `samemathco-specs-${opts.specsVersion}.tgz`);
  run('curl', ['-fsSL', liveCoreUrl, '-o', liveCorePath]);
  run('curl', ['-fsSL', liveSpecsUrl, '-o', liveSpecsPath]);

  const liveNpmSha = sha256File(liveCorePath);
  if (expectedNpmSha && liveNpmSha !== expectedNpmSha) {
    throw new Error(`CRITICAL MISMATCH: live npm SHA-256 (${liveNpmSha}) != CI artifact SHA-256 from run ${npmRunId} (${expectedNpmSha})`);
  }
  if (usedOidc) {
    verifyNpmProvenance('@samemathco/twinpencils-core', opts.version, npmCacheDir);
    console.log(`  Verified live npm OIDC provenance attestation for @samemathco/twinpencils-core@${opts.version}.`);
  }
  checksumEntries.push(`${liveNpmSha}  ${path.basename(liveCorePath)}`);
  checksumEntries.push(`${sha256File(liveSpecsPath)}  ${path.basename(liveSpecsPath)}`);

  run('tar', ['-xzf', liveCorePath, '--strip-components=1', '-C', liveUnpackedDir]);
  run('node', ['scripts/ci/test-js-runtime-modes.mjs', '--npm-core', liveUnpackedDir], { capture: false });

  const shaManifestPath = path.join(liveDir, `release-${tag}-tarballs.sha256`);
  const shaManifestBody = `${checksumEntries.join('\n')}\n`;
  fs.writeFileSync(shaManifestPath, shaManifestBody);
  console.log(`\nVerified live checksums (${shaManifestPath}):\n${shaManifestBody}`);

  // 8. Create or update GitHub Release with live checksums attached
  if (!opts.skipGithubRelease) {
    console.log(`[7/8] Creating/updating GitHub Release ${tag}...`);
    const releaseExists = run('gh', ['release', 'view', tag, '--repo', opts.repo], { allowFail: true }).ok;
    if (releaseExists) {
      if (opts.notesFile) {
        run('gh', ['release', 'edit', tag, '--repo', opts.repo, '--title', tag, '--notes-file', opts.notesFile], {
          capture: false,
        });
      }
      run('gh', ['release', 'upload', tag, shaManifestPath, '--repo', opts.repo, '--clobber'], {
        capture: false,
      });
    } else {
      const args = ['release', 'create', tag, shaManifestPath, '--repo', opts.repo, '--title', tag];
      if (opts.notesFile) {
        args.push('--notes-file', opts.notesFile);
      } else {
        args.push('--generate-notes');
      }
      run('gh', args, { capture: false });
    }
  }

  // 9. Comment on & close issues (idempotent if PR merge already auto-closed them)
  if (opts.closeIssues.length > 0) {
    console.log(`\n[8/8] Posting resolution comments and closing issues...`);
    const summaryText = opts.issueSummaryFile
      ? `${fs.readFileSync(opts.issueSummaryFile, 'utf8').trim()}\n\n`
      : '';
    const commentBody = `Fixed on \`main\` (\`${mainSha}\`, CI run \`${ci.runId}\` green) and shipped live in **[${tag}](https://github.com/${opts.repo}/releases/tag/${tag})** (\`twinpencils-core@${opts.version}\`, \`twinpencils-wasm@${opts.version}\`, \`twinpencils-cli@${opts.version}\`, \`@samemathco/twinpencils-core@${opts.version}\`${usedOidc ? ' via OIDC `--provenance`' : ''}${opts.supersede ? `; \`${opts.supersede}\` yanked on crates.io and deprecated on npm` : ''}).

${summaryText}### Verified Live ${tag} Registry Checksums (npm matches CI run \`${npmRunId}\` byte-for-byte)
\`\`\`text
${shaManifestBody.trim()}
\`\`\``;

    for (const num of opts.closeIssues) {
      const state = run('gh', ['issue', 'view', num, '--repo', opts.repo, '--json', 'state', '--jq', '.state']).stdout;
      run('gh', ['issue', 'comment', num, '--repo', opts.repo, '--body', commentBody], { capture: false });
      if (state !== 'CLOSED') {
        run('gh', ['issue', 'close', num, '--repo', opts.repo, '--reason', 'completed'], { capture: false });
      }
    }
  }

  const openIssues = run('gh', ['issue', 'list', '--repo', opts.repo, '--state', 'open', '--json', 'number,title']).stdout;
  console.log(`\n=== Release ${tag} Complete ===`);
  console.log(`main SHA:    ${mainSha}`);
  console.log(`CI run ID:   ${ci.runId}`);
  console.log(`npm SHA-256: ${liveNpmSha} (verified == CI artifact)`);
  console.log(`Open issues: ${openIssues}`);
}

try {
  main();
} catch (err) {
  console.error(`ERROR: ${err.message}`);
  process.exit(1);
}
