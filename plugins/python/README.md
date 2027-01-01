# Python command plugin

See [the MCP guide](../../docs/mcp.md#python-scripts-in-a-native-session) for an invocation. `builtin:python` is the native package built into `pcbcraft` with `--features plugins`. The guest is a Craft 0.2 command component; it is not a Python process or a new MCP tool.

## Rebuild and verify

From the repository root on Linux x86-64, with stable Rust (qualification: 1.100.0), Python 3 and cargo-deny 0.20.2:

```sh
rustup target add wasm32-unknown-unknown
python3 plugins/python/build.py --verify
cargo deny --locked check licenses sources bans
(cd plugins/python && cargo deny --locked check licenses sources bans)
PCBCRAFT_PYTHON_PLAIN="$PWD/plugins/python/target/verified/plain.wasm" \
  cargo test --locked -p pcbcraft-engine --features plugins --lib plugin_host::runtime_tests::python:: -- --nocapture --test-threads=1
cargo test --locked -p pcbcraft-mcp --features plugins --lib bundled_python_uses_plugin_inspect_and_run
cargo build --locked -p pcbcraft --features plugins
```

`build.py` always runs Wizer and validates the wrapped component before writing `plugin.wasm`. With `--verify` it also compares two clean builds and injects forbidden entropy and host calls into separate negative controls. Plain and snapshot cores run the same expression twice each in fresh instances. `hash('x')` must match RustPython's `HashSecret::new(42).hash_str("x")` on wasm32; both dict and set iterate the probe's `z, x, y` in that order. The build uses a fixed hash seed, not random data. No WASI is linked, and both Craft imports trap during snapshotting. The guest-only compiler wrapper normalizes RustPython's build timestamp strings. A [build-only derive patch](vendor/rustpython-derive-impl/PATCH.md) orders macro-generated property registrations and frozen modules. The app links neither the wrapper nor Wizer.

## Typed command bindings

`pcbcraft_commands.py` (pure Python, no imports) and `pcbcraft_commands.pyi` (type stub for editors and type checkers) are generated from `docs/schemas/command-contracts.json` and the plugin allowlist constant `COMMANDS` in `crates/engine/src/plugin_host.rs`. Window commands and commands outside `COMMANDS` are omitted. The guest compiles and registers `pcbcraft_commands` in `sys.modules` inside `wizer.initialize`.

Import a namespace inside the guest, for example:

```python
from pcbcraft_commands import project, schematic

sheet = schematic.inspect_sheet()
project.rename(name="Demo")
```

Add `plugins/python` to your editor's Python search path for the stub (Python 3.11+). Omit optional keywords to leave them out of the JSON request; pass `None` only where a type includes `None`. The host still checks values, permissions and revisions. The contracts describe parameters, not result fields, so replies are typed as `dict[str, Any]`.

Regenerate and check freshness from the repository root after changing `command-contracts.json` or `plugin_host::COMMANDS`. Review the package grants in `manifest.json` separately when the allowlist changes; the tests require them to match the generated interface.

```sh
python -B scripts/generate_python_command_bindings.py --write
python -B scripts/generate_python_command_bindings.py --check
python -B -m unittest discover -s scripts -p 'test_python_command_bindings.py'
```

Rebuild `plugin.wasm` with `python3 plugins/python/build.py --verify` whenever `pcbcraft_commands.py` changes.

## Runtime limits

The manifest requests 1 billion fuel (about four times the 259,521,945-fuel JSON qualification task), 64 MiB linear memory, 5 seconds of guest runtime and 256 host calls. Successful runs report fuel in `run_usage` and a debug log. Craft does not supply a usage record for a failed guest. Script exceptions return at most 4,096 UTF-8 bytes of traceback. Command arguments and returns cross `commands.run` as JSON; use JSON-compatible values and integers representable as signed or unsigned 64-bit numbers. Commands, including annotation approval checks, are enforced by the host. The contract and transaction tests exercise real package bytes.
