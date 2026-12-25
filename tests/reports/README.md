# Reporters' tests

One file per issue, as the reporter wrote it: `NAME.test.mjs`, plain `node:test`, `import * as tp from '@samemathco/twinpencils-core'`, made-up loans only.

```sh
node scripts/ci/run-reports.mjs --published 0.14.0                   # the package from npm
node scripts/ci/run-reports.mjs --package dist/unpacked/npm-core     # your build
node scripts/ci/run-reports.mjs --published 0.14.0 --must-fail NAME  # a new report has to fail on the last release first
```

Don't edit a file to make it pass. If a test is wrong, say so in its issue, and replace the file when that is settled.
