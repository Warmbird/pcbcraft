//! One interpreter per fresh Craft instance. Wizer constructs it before packaging;
//! the lazy path also lets the verification build exercise the uninitialized core.
use std::{
    cell::{OnceCell, RefCell},
    fmt,
};

mod json;

use rustpython_vm::{Interpreter, PyObjectRef, PyResult, Settings, VirtualMachine, builtins::PyStrRef, py_io, py_serde, scope::Scope};
use serde::Deserialize;
use serde_json::Value;

wit_bindgen::generate!({ world: "command-plugin" });
use craft::plugin::{
    commands, log,
    types::{FieldFailure, PluginError},
};

// Like PYTHONHASHSEED=42, not a source of entropy or a security boundary.
const HASH_SEED: u32 = 42;
const OUTPUT_BYTES: usize = 1024; // one Craft log message per script, not per print
const TRACE_BYTES: usize = 4096;
const COMMAND_BINDINGS: &str = include_str!("../pcbcraft_commands.py");

thread_local! {
    static PYTHON: OnceCell<(Interpreter, Scope)> = const { OnceCell::new() };
    static OUTPUT: RefCell<Limited<OUTPUT_BYTES>> = const { RefCell::new(Limited(String::new())) };
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    script: String,
    #[serde(default)]
    args: Value,
}

/// Cap the retained UTF-8 text even when exception formatting makes several writes.
struct Limited<const N: usize>(String);

impl<const N: usize> fmt::Write for Limited<N> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let end = text.floor_char_boundary(N - self.0.len());
        self.0.push_str(&text[..end]);
        if end == text.len() { Ok(()) } else { Err(fmt::Error) }
    }
}

impl<const N: usize> py_io::Write for Limited<N> {
    type Error = fmt::Error;
    fn write_fmt(&mut self, args: fmt::Arguments<'_>) -> fmt::Result {
        fmt::write(self, args)
    }
}

/// Keep Python's normal print semantics (including sep, end and flush). The host
/// removes control characters, so represent newlines as visible line separators.
fn capture(text: PyStrRef, vm: &VirtualMachine) -> PyResult<usize> {
    let text = text.to_str().ok_or_else(|| vm.new_value_error("stdout requires UTF-8"))?;
    OUTPUT.with_borrow_mut(|out| {
        for ch in text.chars() {
            if fmt::Write::write_char(out, if ch == '\n' { '⏎' } else { ch }).is_err() {
                break;
            }
        }
    });
    Ok(text.chars().count())
}

/// Cross the one command boundary using JSON, never Python representations.
fn run(name: PyStrRef, args: PyObjectRef, vm: &VirtualMachine) -> PyResult {
    let name = name.to_str().ok_or_else(|| vm.new_value_error("command name requires UTF-8"))?;
    let args = json::to_string(vm, &args).map_err(|e| vm.new_type_error(e.to_string()))?;
    let reply = commands::run(name, &args).map_err(|e| vm.new_runtime_error(format!("{e:?}")))?;
    py_serde::deserialize(vm, &mut serde_json::Deserializer::from_str(&reply)).map_err(|e| vm.new_value_error(e.to_string()))
}

/// Construct the Python surface without running a script or touching the host.
fn interpreter() -> (Interpreter, Scope) {
    let mut settings = Settings::default();
    settings.hash_seed = Some(HASH_SEED);
    settings.isolated = true;
    let python = Interpreter::without_stdlib(settings);
    let scope = python.enter(|vm| {
        let scope = vm.new_scope_with_builtins();
        let run_fn: PyObjectRef = vm.new_function("run", run).into();
        scope.globals.set_item("run", run_fn.clone(), vm).unwrap();
        scope.globals.set_item("_capture", vm.new_function("_capture", capture).into(), vm).unwrap();
        let out = vm.run_block_expr(scope.clone(), "type('Output', (), {'write': staticmethod(_capture), 'flush': lambda self: None})()").unwrap();
        vm.sys_module.set_attr("stdout", out, vm).unwrap();
        let bootstrap = vm.new_scope_with_builtins();
        bootstrap.globals.set_item("_run", run_fn, vm).unwrap();
        bootstrap.globals.set_item("_source", py_serde::deserialize(vm, Value::String(COMMAND_BINDINGS.into())).unwrap(), vm).unwrap();
        vm.run_block_expr(
            bootstrap,
            concat!(
                "import sys\n",
                "_mod = type(sys)('pcbcraft_commands')\n",
                "_mod.__dict__['run'] = _run\n",
                "exec(_source, _mod.__dict__)\n",
                "sys.modules['pcbcraft_commands'] = _mod\n",
                "None",
            ),
        )
        .unwrap();
        scope
    });
    (python, scope)
}

/// Negative controls make the build prove these calls trap inside initialization.
#[unsafe(export_name = "wizer.initialize")]
pub extern "C" fn initialize() {
    #[cfg(feature = "probe-entropy")]
    getrandom::fill(&mut [0; 8]).unwrap();
    #[cfg(feature = "probe-host")]
    log::log(log::Level::Info, "forbidden during initialization");
    PYTHON.with(|slot| {
        slot.get_or_init(interpreter);
    });
}

// wasm32-unknown-unknown has no entropy import. Fail closed, including in Wizer.
#[unsafe(no_mangle)]
unsafe extern "Rust" fn __getrandom_v03_custom(_: *mut u8, _: usize) -> Result<(), getrandom::Error> {
    core::arch::wasm32::unreachable()
}

fn invalid(reason: String) -> PluginError {
    PluginError::InvalidInput(FieldFailure { field: "script".into(), reason })
}

struct Python;
impl exports::craft::plugin::entry::Guest for Python {
    /// Return only the final expression. Uncaught exceptions and non-JSON results
    /// are entry errors, so Craft discards even earlier successful commands.
    fn execute(_entry: String, params: String) -> Result<String, PluginError> {
        let Input { script, args } = serde_json::from_str(&params).map_err(|e| invalid(e.to_string()))?;
        let result = PYTHON.with(|slot| {
            let (python, scope) = slot.get_or_init(interpreter);
            python.enter(|vm| {
                let args = py_serde::deserialize(vm, args).map_err(|e| invalid(e.to_string()))?;
                let value = scope.globals.set_item("args", args, vm).and_then(|()| vm.run_block_expr(scope.clone(), &script)).map_err(|exc| {
                    let mut trace = Limited::<TRACE_BYTES>(String::new());
                    let _ = vm.write_exception(&mut trace, &exc);
                    invalid(trace.0)
                })?;
                json::to_string(vm, &value).map_err(|e| invalid(e.to_string()))
            })
        });
        let text = OUTPUT.with_borrow_mut(|out| std::mem::take(&mut out.0));
        if !text.is_empty() {
            log::log(log::Level::Info, &text);
        }
        result
    }
}
export!(Python);

/// Core-only build probe, not an entry in the exported component interface.
/// Exercise the same input, block evaluator and JSON result as a real invocation.
#[unsafe(export_name = "verify.seed")]
pub extern "C" fn verify_seed() -> i64 {
    use exports::craft::plugin::entry::Guest;
    let input = concat!(
        r#"{"script":"import pcbcraft_commands\nassert pcbcraft_commands.COMMANDS\n"#,
        r#"d = dict.fromkeys(args)\n[hash('x'), list(d), list(set(args)), sum(range(101))]", "args":["z","x","y"]}"#,
    );
    let encoded = Python::execute("run".into(), input.into()).unwrap();
    let expected = rustpython_vm::common::hash::HashSecret::new(HASH_SEED).hash_str("x");
    assert_eq!(serde_json::from_str::<Value>(&encoded).unwrap(), serde_json::json!([expected, ["z", "x", "y"], ["z", "x", "y"], 5050]));
    expected
}
