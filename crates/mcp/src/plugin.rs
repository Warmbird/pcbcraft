//! Host-side helpers for `plugin.inspect` and `plugin.run` (#100 PR D).
//!
//! Filesystem reads live here (never in `pcbcraft-engine`) and bound every manifest and
//! WebAssembly component read before validation or hashing. Browser (`wasm32`) builds keep
//! inline inspection and refuse `plugin.run` with [`NO_EXECUTION_HOST`].

use std::sync::{Arc, atomic::AtomicBool};

#[cfg(not(target_arch = "wasm32"))]
use std::{
    fs,
    io::Read as _,
    path::{Path, PathBuf},
};

#[cfg(target_arch = "wasm32")]
use pcbcraft_engine::plugin_host::NO_EXECUTION_HOST;
#[cfg(not(target_arch = "wasm32"))]
use pcbcraft_engine::plugin_host::{
    Event, MAX_COMPONENT_BYTES, MAX_MANIFEST_BYTES, PackageBytes, inspect_package_bytes, parse_manifest, run_package_on_session,
};
use pcbcraft_engine::{
    Session,
    error_codes::ErrorCode,
    plugin_host::{HostError, INSPECT_COMMAND, RUN_COMMAND, RunReport, inspect_from_inline_params},
};
use serde_json::{Value, json};

use crate::Failure;

/// Maximum byte length of a native package path argument.
#[cfg(not(target_arch = "wasm32"))]
const MAX_PACKAGE_PATH_BYTES: usize = 4096;

/// Validated parameters for a `plugin.run` invocation.
#[derive(Clone, Debug)]
pub struct PluginRunParams {
    pub path: String,
    pub approval: String,
    pub entry: String,
    pub params: Value,
}

/// Whether `id` is one of the host-provided `plugin.*` commands.
pub fn is_plugin_command(id: &str) -> bool {
    matches!(id, INSPECT_COMMAND | RUN_COMMAND)
}

/// Convert a [`HostError`] into an MCP [`Failure`], preserving both the stable [`ErrorCode`]
/// and the serialized runtime error object (including `kind`, `limit`, `allowed`, etc.) in
/// `Failure::details`.
pub fn failure_from_host_error(error: HostError) -> Failure {
    let code = match &error {
        HostError::StaleRevision { .. } => ErrorCode::StaleRevision,
        HostError::PermissionDenied { .. } => ErrorCode::OutOfScope,
        HostError::InvalidManifest { .. } | HostError::InvalidInput { .. } => ErrorCode::InvalidParams,
        HostError::LimitExceeded { .. } | HostError::OverCeiling { .. } | HostError::Exhausted { .. } => ErrorCode::CapExceeded,
        HostError::Cancelled => ErrorCode::Cancelled,
        HostError::Unsupported { .. }
        | HostError::UnsupportedCapability { .. }
        | HostError::InteractiveRequired { .. }
        | HostError::CommandFailed { .. }
        | HostError::UserStorageConflict { .. }
        | HostError::Trap { .. } => ErrorCode::Unavailable,
    };
    let message = error.to_string();
    let mut failure = Failure::new(code, message);
    if let Ok(Value::Object(details)) = serde_json::to_value(&error) {
        failure = failure.with_details(details);
    }
    failure
}

/// Parse and validate `plugin.run` command parameters without touching the filesystem.
pub fn parse_run_params(params: &Value) -> Result<PluginRunParams, Failure> {
    let Some(object) = params.as_object() else {
        return Err(Failure::new(ErrorCode::InvalidParams, "plugin.run parameters must be a JSON object"));
    };
    let path = object
        .get("path")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Failure::new(ErrorCode::InvalidParams, "plugin.run requires a non-empty `path` string"))?;
    let approval = object
        .get("approval")
        .and_then(Value::as_str)
        .filter(|value| value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .ok_or_else(|| {
            Failure::new(
                ErrorCode::InvalidParams,
                "plugin.run requires `approval` to be the 64-character lowercase SHA-256 hex hash from plugin.inspect",
            )
        })?;
    let entry = object
        .get("entry")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Failure::new(ErrorCode::InvalidParams, "plugin.run requires a non-empty `entry` string"))?;
    let guest_params = match object.get("params") {
        None | Some(Value::Null) => json!({}),
        Some(value) if value.is_object() => value.clone(),
        Some(_) => return Err(Failure::new(ErrorCode::InvalidParams, "plugin.run `params` must be a JSON object")),
    };
    Ok(PluginRunParams { path: path.to_owned(), approval: approval.to_owned(), entry: entry.to_owned(), params: guest_params })
}

/// Read one regular file inside a package with a strict byte ceiling, refusing symlinks and
/// non-regular files.
#[cfg(not(target_arch = "wasm32"))]
fn read_bounded_regular_file(path: &Path, label: &str, max_bytes: usize) -> Result<Vec<u8>, HostError> {
    let meta = fs::symlink_metadata(path)
        .map_err(|error| HostError::InvalidInput { field: label.into(), reason: format!("cannot read `{}`: {error}", path.display()) })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(HostError::PermissionDenied { permission: format!("plugin {label} must be a regular non-symlink file") });
    }
    if meta.len() > max_bytes as u64 {
        return Err(HostError::LimitExceeded { limit: format!("{label} size exceeds {max_bytes} bytes") });
    }
    let file = fs::File::open(path)
        .map_err(|error| HostError::InvalidInput { field: label.into(), reason: format!("cannot open `{}`: {error}", path.display()) })?;
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0).min(max_bytes));
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| HostError::InvalidInput { field: label.into(), reason: format!("cannot read `{}`: {error}", path.display()) })?;
    if bytes.len() > max_bytes {
        return Err(HostError::LimitExceeded { limit: format!("{label} size exceeds {max_bytes} bytes") });
    }
    Ok(bytes)
}

/// Resolve the reserved `builtin:python` package without filesystem access. For
/// native package folders refuse symlinks and bound both reads before hashing.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_package_dir(path: &Path) -> Result<PackageBytes, HostError> {
    if path.as_os_str() == "builtin:python" {
        return Ok(pcbcraft_engine::plugin_host::bundled_python());
    }
    let raw = path.to_string_lossy();
    if raw.is_empty() || raw.len() > MAX_PACKAGE_PATH_BYTES {
        return Err(HostError::InvalidInput { field: "path".into(), reason: "package path must be 1..4096 bytes".into() });
    }
    let dir_meta = fs::symlink_metadata(path)
        .map_err(|error| HostError::InvalidInput { field: "path".into(), reason: format!("cannot inspect `{}`: {error}", path.display()) })?;
    if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
        return Err(HostError::PermissionDenied { permission: "plugin package path must be a real directory, not a symlink".into() });
    }
    let folder = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| HostError::InvalidInput { field: "path".into(), reason: "package path has no valid folder name".into() })?
        .to_owned();

    let manifest_bytes = read_bounded_regular_file(&path.join("manifest.json"), "manifest.json", MAX_MANIFEST_BYTES)?;
    let manifest = parse_manifest(&manifest_bytes, &folder)?;
    let component_bytes = if let Some(runtime) = &manifest.runtime {
        let module_path: PathBuf = path.join(&runtime.module);
        read_bounded_regular_file(&module_path, &runtime.module, runtime.max_component_bytes().min(MAX_COMPONENT_BYTES))?
    } else {
        Vec::new()
    };
    Ok(PackageBytes { folder, manifest_bytes, component_bytes })
}

/// Handle `plugin.inspect` from either a native package `path` or inline browser parameters.
pub fn inspect_from_params(params: &Value) -> Result<Value, Failure> {
    if let Some(path) = params.get("path").and_then(Value::as_str) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let package = read_package_dir(Path::new(path)).map_err(failure_from_host_error)?;
            let inspected =
                inspect_package_bytes(&package.folder, &package.manifest_bytes, &package.component_bytes).map_err(failure_from_host_error)?;
            return Ok(inspected.to_json());
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = path;
            return Err(Failure::new(
                ErrorCode::InvalidParams,
                "filesystem package paths are unavailable in the web build; pass inline `folder`, `manifest`, and `component_base64`",
            ));
        }
    }
    inspect_from_inline_params(params).map(|inspected| inspected.to_json()).map_err(failure_from_host_error)
}

/// Synchronously run `plugin.run` against `session` (used by headless MCP and CLI).
/// On `wasm32`, immediately refuses with [`NO_EXECUTION_HOST`].
pub fn run_on_session(
    session: &mut Session,
    params: &Value,
    cancelled: Arc<AtomicBool>,
    on_progress: Option<crate::ProgressCallback>,
) -> Result<(Value, RunReport), Box<(Failure, RunReport)>> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (session, params, cancelled, on_progress);
        Err(Box::new((failure_from_host_error(HostError::Unsupported { reason: NO_EXECUTION_HOST.into() }), RunReport::default())))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let parsed = parse_run_params(params).map_err(|failure| Box::new((failure, RunReport::default())))?;
        let package = read_package_dir(Path::new(&parsed.path)).map_err(|error| Box::new((failure_from_host_error(error), RunReport::default())))?;
        let outcome = run_package_on_session(session, &package, &parsed.approval, &parsed.entry, &parsed.params, cancelled, move |event| {
            if let Event::Progress(fraction, message) = event
                && let Some(callback) = &on_progress
            {
                callback(fraction, message);
            }
        })
        .map_err(|err| {
            let (error, report) = *err;
            Box::new((failure_from_host_error(error), report))
        })?;
        Ok((outcome.to_json(), outcome.report))
    }
}

#[cfg(test)]
mod tests {
    use pcbcraft_engine::{
        SessionScope,
        plugin_host::{INSPECT_COMMAND, RUN_COMMAND, approval_hash},
    };
    use serde_json::{Value, json};

    use crate::{Headless, Server, TimingSink};

    #[test]
    fn headless_with_timing_dispatches_plugin_inspect_and_run_on_all_targets() {
        let mut server = Server::new(Box::new(Headless::with_scope(SessionScope::ReadOnly, None).with_plugins())).with_timing(TimingSink::memory().0);
        let manifest = r#"{"id":"inline-check","name":"Inline Check","version":"0.1.0","description":"Check","capabilities":["commands@0.2"],"runtime":{"module":"plugin.wasm","entries":[{"name":"run","effect":"read","input_schema":{"type":"object","additionalProperties":false,"properties":{}}}],"commands":[]}}"#;
        let wasm = [0x00_u8, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00];
        let inspect = server
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "execute",
                    "arguments": {
                        "command": INSPECT_COMMAND,
                        "params": {"folder": "inline-check", "manifest": manifest, "component_base64": "AGFzbQ0AAQA="}
                    }
                }
            }))
            .unwrap();
        assert_ne!(inspect["result"]["isError"], true, "{inspect}");
        let body: Value = serde_json::from_str(inspect["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["manifest"]["id"], "inline-check");
        assert_eq!(body["approval"], approval_hash(manifest.as_bytes(), &wasm));

        let run = server
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "execute",
                    "arguments": {
                        "command": RUN_COMMAND,
                        "params": {}
                    }
                }
            }))
            .unwrap();
        assert_eq!(run["result"]["isError"], true, "{run}");
        #[cfg(target_arch = "wasm32")]
        {
            assert_eq!(run["result"]["structuredContent"]["error"]["details"]["kind"], "unsupported", "{run}");
            assert!(
                run["result"]["structuredContent"]["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(pcbcraft_engine::plugin_host::NO_EXECUTION_HOST),
                "{run}"
            );
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            assert_eq!(run["result"]["structuredContent"]["error"]["code"], "invalid_params", "{run}");
        }
    }
}
