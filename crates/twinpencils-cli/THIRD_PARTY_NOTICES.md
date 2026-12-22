# Third-Party Notices and Licenses

The user-owned TwinPencils Core libraries and bindings in this distribution are licensed under the **Apache License, Version 2.0** (see `LICENSE`).

Compiled WebAssembly (`twinpencils_wasm_bg.wasm` + `twinpencils_wasm.js`) and native CLI (`twinpencils-cli`) distributions statically link Rust dependencies and the Rust standard library (`std`/`core`/`alloc`, dual-licensed `MIT OR Apache-2.0`). All third-party components retain their respective copyrights and licenses preserved below.

## Exact Per-Package Dependency Scope (`cargo tree --offline`)

| Package | Runtime / Linked Crates | Build-Time Proc-Macro Crates | Total Third-Party Crates |
| --- | --- | --- | ---: |
| `twinpencils-core` (Rust lib) | `serde`, `serde_core`, `serde_json`, `itoa`, `memchr`, `zmij` (6) | `serde_derive`, `proc-macro2`, `quote`, `syn`, `unicode-ident` (5) | **11** |
| `twinpencils-cli` (Rust binary) | Same 6 crates + Rust `std`/`core`/`alloc` | Same 5 proc-macro crates | **11** |
| `twinpencils-wasm` & npm WASM Core | Same 6 crates + `wasm-bindgen`, `wasm-bindgen-shared`, `cfg-if` (9) + Rust `std`/`core`/`alloc` | Same 5 crates + `wasm-bindgen-macro`, `wasm-bindgen-macro-support`, `bumpalo`, `rustversion` (9) | **18** |
| npm Specs & Conformance package | None (Node.js built-ins only) | None (`schema.test.cjs` optionally uses local `ajv`/`ajv-formats`, not bundled) | **0** |

## Algorithm & Standard Attributions (Non-Dependency)

- **`crates/twinpencils-core/src/date.rs` (`to_epoch_days`, `from_epoch_days`):** Implements Howard Hinnant's `days_from_civil` and `civil_from_days` civil-calendar algorithms (published in the public domain by Howard Hinnant, 2013; `http://howardhinnant.github.io/date_algorithms.html`).
- **`crates/twinpencils-core/src/calendar.rs`, `tila.rs`, `timing.rs`:** Implement standard financial day-count formulas (ISDA ACTUAL/ACTUAL, 30E/360, ISDA 30U/360), Federal Reserve Regulation Z Appendix J actuarial APR bisection, and statutory US federal holiday rules.
- **WASM Build Tooling:** JavaScript glue and WebAssembly bindings are generated with `wasm-bindgen` (`MIT OR Apache-2.0`). When built via `wasm-pack` with `wasm-opt` (Binaryen, `Apache-2.0`) present in the build environment, `wasm-pack` applies `-O` bytecode optimization at build time (no Binaryen runtime code is linked into the output `.wasm`, and `wasm-opt` is not required to compile from source).

## Runtime / Linked Dependencies (`Cargo.lock`)

| Crate | SPDX License | Scope |
| --- | --- | --- |
| `serde-1.0.230` | `MIT OR Apache-2.0` | Runtime (core, wasm, cli) |
| `serde_core-1.0.230` | `MIT OR Apache-2.0` | Runtime (core, wasm, cli) |
| `serde_json-1.0.157` | `MIT OR Apache-2.0` | Runtime (core, wasm, cli) |
| `itoa-1.0.19` | `MIT OR Apache-2.0` | Runtime (via serde_json) |
| `memchr-2.8.4` | `Unlicense OR MIT` | Runtime (via serde_json) |
| `zmij-1.0.23` | `MIT` | Runtime (via serde_json) |
| `wasm-bindgen-0.2.130` | `MIT OR Apache-2.0` | Runtime (wasm + generated JS glue) |
| `wasm-bindgen-shared-0.2.130` | `MIT OR Apache-2.0` | Runtime (wasm) |
| `cfg-if-1.0.5` | `MIT OR Apache-2.0` | Runtime (via wasm-bindgen) |
| Rust Standard Library (`std`, `core`, `alloc`) | `MIT OR Apache-2.0` | Statically linked in compiled binaries (Copyright (c) The Rust Project Developers) |

## Build-Time / Procedural-Macro Dependencies (`Cargo.lock`)

| Crate | SPDX License | Scope |
| --- | --- | --- |
| `bumpalo-3.20.4` | `MIT OR Apache-2.0` | Build-time proc-macro (via wasm-bindgen-macro-support) |
| `proc-macro2-1.0.107` | `MIT OR Apache-2.0` | Build-time proc-macro |
| `quote-1.0.47` | `MIT OR Apache-2.0` | Build-time proc-macro |
| `rustversion-1.0.23` | `MIT OR Apache-2.0` | Build-time (via wasm-bindgen) |
| `serde_derive-1.0.230` | `MIT OR Apache-2.0` | Build-time proc-macro (via serde) |
| `syn-3.0.10` | `MIT OR Apache-2.0` | Build-time proc-macro |
| `unicode-ident-1.0.27` | `(MIT OR Apache-2.0) AND Unicode-3.0` | Build-time proc-macro (via proc-macro2/syn) |
| `wasm-bindgen-macro-0.2.130` | `MIT OR Apache-2.0` | Build-time proc-macro (via wasm-bindgen) |
| `wasm-bindgen-macro-support-0.2.130` | `MIT OR Apache-2.0` | Build-time proc-macro (via wasm-bindgen-macro) |

## Verbatim Third-Party License & Copyright Texts

*(Where a crate is dual-licensed `MIT OR Apache-2.0`, the canonical Apache License, Version 2.0 text is provided in `LICENSE` and any upstream MIT copyright notices are preserved below. For `zmij` (`MIT`), `memchr` (`Unlicense OR MIT`), and `unicode-ident` (`Unicode-3.0`), the full upstream texts are included verbatim.)*

### zmij-1.0.23

#### `LICENSE-MIT`
```text
Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

### memchr-2.8.4

#### `COPYING`
```text
This project is dual-licensed under the Unlicense and MIT licenses.

You may use this code under the terms of either license.
```

#### `LICENSE-MIT`
```text
The MIT License (MIT)

Copyright (c) 2015 Andrew Gallant

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
THE SOFTWARE.
```

#### `UNLICENSE`
```text
This is free and unencumbered software released into the public domain.

Anyone is free to copy, modify, publish, use, compile, sell, or
distribute this software, either in source code form or as a compiled
binary, for any purpose, commercial or non-commercial, and by any
means.

In jurisdictions that recognize copyright laws, the author or authors
of this software dedicate any and all copyright interest in the
software to the public domain. We make this dedication for the benefit
of the public at large and to the detriment of our heirs and
successors. We intend this dedication to be an overt act of
relinquishment in perpetuity of all present and future rights to this
software under copyright law.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.
IN NO EVENT SHALL THE AUTHORS BE LIABLE FOR ANY CLAIM, DAMAGES OR
OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE,
ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR
OTHER DEALINGS IN THE SOFTWARE.

For more information, please refer to <http://unlicense.org/>
```

### wasm-bindgen-0.2.130 (and wasm-bindgen-shared, wasm-bindgen-macro, wasm-bindgen-macro-support)

#### `LICENSE-MIT`
```text
Copyright (c) 2014 Alex Crichton

Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

### cfg-if-1.0.5

#### `LICENSE-MIT`
```text
Copyright (c) 2014 Alex Crichton

Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

### bumpalo-3.20.4

#### `LICENSE-MIT`
```text
Copyright (c) 2019 Nick Fitzgerald

Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

### serde-1.0.230 (and serde_core, serde_derive, serde_json, itoa, proc-macro2, quote, rustversion, syn)

#### `LICENSE-MIT`
```text
Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

### unicode-ident-1.0.27

#### `LICENSE-MIT`
```text
Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

#### `LICENSE-UNICODE`
```text
UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 1991-2023 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a
copy of data files and any associated documentation (the "Data Files") or
software and any associated documentation (the "Software") to deal in the
Data Files or Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the
Data Files or Software are furnished to do so, provided that either (a)
this copyright and permission notice appear with all copies of the Data
Files or Software, or (b) this copyright and permission notice appear in
associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF
THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION,
ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA
FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall
not be used in advertising or otherwise to promote the sale, use or other
dealings in these Data Files or Software without prior written
authorization of the copyright holder.
```
