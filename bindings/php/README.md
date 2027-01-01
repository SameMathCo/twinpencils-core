# TwinPencils Core — PHP SDK (In-Repo, Unpublished)

Zero-dependency PHP 8.1+ built-in `ext-ffi` bindings for `twinpencils-ffi` ABI v1 (via `twinpencils_call_json` + `twinpencils_result_clear`), exposing all **43** `twinpencils-core` `v0.31.0` APIs plus metadata.

> **Status:** In-repo and CI-verified; **not published to Packagist**.

## Test

```bash
TWINPENCILS_LIB_PATH="${PWD}/target/release/libtwinpencils_ffi.so" \
php -d ffi.enable=1 bindings/php/tests/conformance_test.php
```

## License

Apache License 2.0 — see [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).
