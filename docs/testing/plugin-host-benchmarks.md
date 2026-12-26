# Matched plugin benchmarks

[Plugin host RFC §10](../RFC/plugin-host.md#10-benchmark-plan) asks how the same
edits compare across four execution paths. This is a headless comparison, not a
performance target. Python/WASM is empty until the interpreter lands. This runner
does not drive a live editor, so it does not measure frame times.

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
measurements without imposing a timing threshold.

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
