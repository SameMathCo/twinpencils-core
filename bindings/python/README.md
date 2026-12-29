# TwinPencils Core — Python SDK (In-Repo, Unpublished)

Zero-dependency Python 3.9+ `ctypes` bindings for the hardened `twinpencils-ffi` C ABI (`v1`), exposing all **43** `twinpencils-core` `v0.25.0` APIs plus ABI metadata helpers.

> **Status:** In-repo and CI-verified; **not published to PyPI** (`Private :: Do Not Upload`).

## Loading the shared library

Build `crates/twinpencils-ffi` (`cargo build --locked --release -p twinpencils-ffi`) and point `TWINPENCILS_LIB_PATH` at the resulting shared library:

- Linux: `libtwinpencils_ffi.so`
- macOS: `libtwinpencils_ffi.dylib`
- Windows: `twinpencils_ffi.dll`

```bash
TWINPENCILS_LIB_PATH=/path/to/libtwinpencils_ffi.so \
PYTHONPATH=bindings/python/src \
python3 -m unittest discover -s bindings/python/tests -v
```

## Example

```python
import twinpencils as tp

print(tp.core_version())
sched = tp.calculate_loan_schedule("2025-01-01", 1_200_000, 1_200, 12)
assert sched["regularPaymentCents"] == 106_619
```

## Guarantees

- Zero runtime dependencies (Python standard library only).
- Thread-safe lazy library loading (`threading.Lock`) with ABI version verification (`== 1`).
- Rejects embedded NUL bytes before crossing FFI.
- Always frees native `TwinPencilsResult` buffers in `try / finally`.
- Maps all C ABI status codes (`1..=5`) to typed subclasses of `TwinPencilsError`.

## License

Apache License 2.0 — see [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).
