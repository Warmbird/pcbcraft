# Matched plugin benchmarks

[Plugin host RFC §10](../RFC/plugin-host.md#10-benchmark-plan) asks how the same
edits compare across four execution paths. This is a headless comparison, not a
performance target. Python/WASM is empty until the interpreter lands. This runner
does not drive a live editor, so it does not measure frame times.

## Results

Machine: AMD EPYC-Rome Processor, 16 vCPU, 30 GiB RAM, Linux x86_64, `rustc 1.100.1 (20ddd0171 2026-11-25)`.
Build profile: `release`. Run count: 3 runs each (medians reported). All project snapshots matched direct Rust.

| Edits | Path | Wall ms | ms/edit | Compile/cache ms | Instantiate¹ ms | JSON ms | WIT² ms | Scratch ms | Geometry ms | Connectivity ms | Adopt ms | Bytes | Turns | Process HWM KiB | WASM peak B |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10 | sequential MCP | 73.937 | 7.3937 | 0.000 | 0.000 | 2.152 | 0.000 | 0.000 | 0.003 | 0.287 | 0.000 | 205139 | 10 | 62092 | 0 |
| 10 | ordered batch | 64.625 | 6.4625 | 0.000 | 0.000 | 0.065 | 0.000 | 0.001 | 0.003 | 0.239 | 0.027 | 1682 | 1 | 62092 | 0 |
| 10 | Rust/WASM cold | 89.269 | 8.9269 | 6.094 | 0.227 | 0.017 | 2.774 | 0.001 | 0.004 | 0.270 | 0.007 | 366 | 1 | 62888 | 131072 |
| 10 | Rust/WASM warm | 72.935 | 7.2935 | 1.197 | 0.281 | 0.028 | 2.866 | 0.001 | 0.003 | 0.277 | 0.006 | 366 | 1 | 64056 | 131072 |
| 10 | direct Rust | 71.001 | 7.1001 | 0.000 | 0.000 | 0.825 | 0.000 | 0.000 | 0.004 | 0.265 | 0.000 | 182656 | 0 | 62076 | 0 |
| 10 | Python/WASM | — | — | — | — | — | — | — | — | — | — | — | — | — | — |
| 100 | sequential MCP | 802.069 | 8.0207 | 0.000 | 0.000 | 47.259 | 0.000 | 0.000 | 0.038 | 2.668 | 0.000 | 4317330 | 100 | 67520 | 0 |
| 100 | ordered batch | 604.979 | 6.0498 | 0.000 | 0.000 | 0.539 | 0.000 | 0.001 | 0.043 | 2.127 | 0.422 | 22780 | 1 | 67524 | 0 |
| 100 | Rust/WASM cold | 763.606 | 7.6361 | 4.046 | 0.222 | 0.021 | 47.012 | 0.001 | 0.032 | 2.205 | 0.007 | 373 | 1 | 67352 | 131072 |
| 100 | Rust/WASM warm | 757.984 | 7.5798 | 1.261 | 0.229 | 0.017 | 41.011 | 0.001 | 0.036 | 2.460 | 0.006 | 373 | 1 | 67876 | 131072 |
| 100 | direct Rust | 768.224 | 7.6822 | 0.000 | 0.000 | 19.288 | 0.000 | 0.000 | 0.035 | 2.602 | 0.000 | 3778416 | 0 | 67520 | 0 |
| 100 | Python/WASM | — | — | — | — | — | — | — | — | — | — | — | — | — | — |
| 1000 | sequential MCP | 22610.073 | 22.6101 | 0.000 | 0.000 | 3478.118 | 0.000 | 0.000 | 1.040 | 56.130 | 0.000 | 277557596 | 1000 | 159188 | 0 |
| 1000 | ordered batch | 6626.629 | 6.6266 | 0.000 | 0.000 | 7.387 | 0.000 | 0.007 | 0.769 | 43.680 | 24.271 | 243451 | 4 | 159188 | 0 |
| 1000 | Rust/WASM cold | 20287.867 | 20.2879 | 4.772 | 0.232 | 0.026 | 3294.096 | 0.001 | 0.922 | 50.434 | 0.017 | 380 | 1 | 159364 | 589824 |
| 1000 | Rust/WASM warm | 20913.822 | 20.9138 | 1.147 | 0.260 | 0.027 | 2829.980 | 0.001 | 0.965 | 54.074 | 0.016 | 379 | 1 | 159364 | 589824 |
| 1000 | direct Rust | 18761.376 | 18.7614 | 0.000 | 0.000 | 1406.312 | 0.000 | 0.000 | 0.870 | 50.627 | 0.000 | 240666971 | 0 | 159112 | 0 |
| 1000 | Python/WASM | — | — | — | — | — | — | — | — | — | — | — | — | — | — |

Python/WASM awaits PR P. Live-editor frames are not measured (headless). 1,000 edits use four batches: 256 + 256 + 256 + 232.

¹ From transaction begin through instantiation to the first host command. ² Guest and WIT/JSON time thereafter, excluding engine commands. Neither is an isolated runtime counter.

Hypotheses (RFC §10, evaluated on `Rust/WASM warm`, reported without tuning):

- Simple edit (10-edit average) in 1–10 ms: **met** (7.2935 ms).
- Warm start below 100 ms: **met** (1.480 ms).
- 100 edits below 1 s: **met** (757.984 ms).

## Reproduce

Use a native x86-64 or AArch64 build, Python 3 and the Rust `wasm32-unknown-unknown`
target (`rustup target add wasm32-unknown-unknown`). From the checkout root:

```sh
cargo run --locked --release -p pcbcraft-app --features plugin-bench --example board_perf -- plugin_bench "$(uname -m)" 3 report.md
```

Replace the machine label with a CPU description for comparisons. The output must
not exist. Use `report.json` instead for the individual samples and medians in
nanoseconds. The harness accepts odd run counts from 1 to 99. The full native
Rust component CI job runs the 10-edit case once, checking the snapshots and
measurements without imposing a timing threshold. The five timed paths added
**371 ms** of work on the release machine (median of the three per-trial sums:
360, 377 and 371 ms). That excludes setup and snapshot checks. The CI log prints
its own elapsed time for the smoke, including guest compilation and comparisons;
it does not include building the native test binary.

## What is compared

Each trial starts each path from the same new two-layer project. A cycle places
an original fixture's built-in resistor, moves it, sets its reference and value,
then draws an unconnected copper track. Ten operations end after the third move;
100 and 1,000 complete 25 and 250 cycles. The guest independently generates its
commands. No imported boards or third-party designs are inputs. After each path,
the harness compares the full `project` inspection to direct Rust, including
symbol and track counts, but not session history. It removes unreferenced random
track IDs and sorts the track records because the engine orders them by UUID.

- Direct Rust calls `Session::execute` and serializes each reply to count bytes.
  Sequential MCP uses one `execute` per edit. `engine.execute_batch` takes one
  request for 10 or 100 edits and **four for 1,000** (256 + 256 + 256 + 232).
- Each cold or warm `plugin.run` executes the entire workflow once. The fixture
  declares a long job. Three additional edit commands (move, set fields, add
  tracks) are exposed to batches and plugins only in the scoped diagnostic call;
  these rows are not claims about availability in the ordinary editor.
- Wall time excludes project setup, Rust-to-WASM guest build, input generation,
  MCP initialization and final comparisons. MCP uses newline-delimited JSON-RPC
  via in-memory streams, including response decoding, not pipes or network I/O.
  Bytes are the total encoded responses. Turns count hypothetical tool calls,
  not model invocations or the guest's internal command calls.
- A unique custom section gives each cold trial new component bytes. Warm trials
  immediately reuse those bytes with a fresh session and instance. Compile/cache
  includes runtime validation. The instantiation interval runs from transaction
  begin to the first host command, including entry setup. Warm start is the median
  of the **per-trial sums** of these two intervals. WIT/JSON is a proxy: remaining
  guest time including WIT crossings and JSON conversion, minus host command time.
  JSON separately reports MCP request parsing and response serialization, or
  direct reply serialization. These are not isolated codec microbenchmarks.
- Scratch and adoption time come from MCP phase records. Geometry sums pin bounds,
  relation finalization and certification; connectivity sums reconciliation and
  connectivity phases. These diagnostics cover instrumented work, not every
  geometry kernel. Phase columns are not a partition of wall time. Linux process
  high-water RSS is cumulative across the run, not incremental per path. WASM
  peak is the runtime's per-invocation memory high-water mark.
