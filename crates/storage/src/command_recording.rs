//! Opt-in capture of shared project commands and verified local replay.

use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
    sync::{Arc, Mutex},
};

use pcbcraft_engine::{
    MAX_PROJECT_NAME_CHARS, Project, Session,
    command_api::COMMAND_API_VERSION,
    edits::{CommandRecordingObserver, recorded_id_scope},
    id_entropy, normalize_project_name,
    persistence::encode_packed,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

const MAX_STEPS: usize = 256;
const MAX_SCRIPT_BYTES: usize = 1024 * 1024;
const MAX_TEXT_BYTES: usize = 256;
const MAX_RENAME_BYTES: usize = MAX_PROJECT_NAME_CHARS * 4;

/// This slice accepts deterministic, self-contained project edits only. In particular it never
/// runs file, library-source, UI or runtime-review commands from a recording.
fn supports(command: &str) -> bool {
    use pcbcraft_engine::{DELETE_SYMBOL, MIRROR_SYMBOL, MOVE_SYMBOL, ROTATE_SYMBOL, SET_FOOTPRINT_REFERENCE_OFFSET, SET_FOOTPRINT_TRANSFORM};
    matches!(
        command,
        "project.rename"
            | "edit.undo"
            | "edit.redo"
            | MOVE_SYMBOL
            | ROTATE_SYMBOL
            | MIRROR_SYMBOL
            | DELETE_SYMBOL
            | SET_FOOTPRINT_TRANSFORM
            | SET_FOOTPRINT_REFERENCE_OFFSET
    )
}

/// These commands take a small flat request, optionally including a bounded 2-integer point
/// object (`{"x_nm": i64, "y_nm": i64}`). Bound copies made on the editor thread and refuse
/// large or arbitrarily nested payloads rather than silently recording an incomplete edit.
fn bounded_params(params: &Value) -> bool {
    params.is_null()
        || params.as_object().is_some_and(|object| {
            object.len() <= 16
                && object.iter().all(|(key, value)| {
                    key.len() <= 64
                        && match value {
                            Value::String(text) => text.len() <= MAX_TEXT_BYTES,
                            Value::Number(_) | Value::Bool(_) | Value::Null => true,
                            Value::Object(nested) => bounded_point_object(nested),
                            Value::Array(_) => false,
                        }
                })
        })
}

/// Validate a normalized `project.rename` name against the engine's character and control limits.
fn valid_rename_name(name: &str) -> bool {
    name.len() <= MAX_RENAME_BYTES && name.trim() == name && normalize_project_name(name).is_ok()
}

/// Validate and retain parameters for a supported committed command. `project.rename` stores its
/// trimmed, validated name so every valid Unicode name up to `MAX_PROJECT_NAME_CHARS` is
/// recordable without copying unbounded surrounding whitespace.
fn capture_params(command: &str, params: &Value) -> Option<Value> {
    if !supports(command) {
        return None;
    }
    if command == "project.rename" {
        let object = params.as_object()?;
        if object.len() != 1 {
            return None;
        }
        let name = normalize_project_name(object.get("name")?.as_str()?).ok()?;
        let mut normalized = serde_json::Map::with_capacity(1);
        normalized.insert("name".to_owned(), Value::String(name.to_owned()));
        return Some(Value::Object(normalized));
    }
    bounded_params(params).then(|| params.clone())
}

/// Replay enforces the same supported command subset and parameter bounds as capture: normalized
/// `project.rename` names within the engine limit and flat bounded parameters for every other
/// supported command.
fn valid_replay_params(command: &str, params: &Value) -> bool {
    if !supports(command) {
        return false;
    }
    if command == "project.rename" {
        return params
            .as_object()
            .is_some_and(|object| object.len() == 1 && object.get("name").and_then(Value::as_str).is_some_and(valid_rename_name));
    }
    bounded_params(params)
}

/// Strictly match a two-integer coordinate object (`{"x_nm": i64, "y_nm": i64}`).
fn bounded_point_object(object: &serde_json::Map<String, Value>) -> bool {
    object.len() == 2 && object.get("x_nm").and_then(Value::as_i64).is_some() && object.get("y_nm").and_then(Value::as_i64).is_some()
}

/// Decode `Step::params` while rejecting duplicate JSON keys at both the top-level object and
/// any one-level nested point object.
fn deserialize_params<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Value, D::Error> {
    struct ParamsVisitor;

    impl<'de> serde::de::Visitor<'de> for ParamsVisitor {
        type Value = Value;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("null or a command parameter object")
        }

        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(Value::Null)
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut entries = serde_json::Map::new();
            while let Some(key) = map.next_key::<String>()? {
                if entries.contains_key(&key) {
                    return Err(serde::de::Error::custom(format!("duplicate field `{key}`")));
                }
                let value = map.next_value_seed(ParamValueSeed { allow_nested_object: true })?;
                entries.insert(key, value);
            }
            Ok(Value::Object(entries))
        }
    }

    deserializer.deserialize_any(ParamsVisitor)
}

/// Seed for scalar parameter values and at most one level of nested point object.
struct ParamValueSeed {
    allow_nested_object: bool,
}

impl<'de> serde::de::DeserializeSeed<'de> for ParamValueSeed {
    type Value = Value;

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> serde::de::Visitor<'de> for ParamValueSeed {
    type Value = Value;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a bounded command parameter value")
    }

    fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Self::Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Self::Value, E> {
        serde_json::Number::from_f64(value).map(Value::Number).ok_or_else(|| E::custom("non-finite number"))
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
        Ok(Value::String(value.to_owned()))
    }

    fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
        Ok(Value::String(value))
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(Value::Null)
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        if !self.allow_nested_object {
            return Err(serde::de::Error::custom("nested parameter object is not allowed"));
        }
        let mut entries = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if entries.contains_key(&key) {
                return Err(serde::de::Error::custom(format!("duplicate field `{key}`")));
            }
            let value = map.next_value_seed(ParamValueSeed { allow_nested_object: false })?;
            entries.insert(key, value);
        }
        Ok(Value::Object(entries))
    }
}

#[derive(Clone, Debug, Serialize)]
struct Step {
    command: String,
    params: Value,
    revision: u64,
}

impl<'de> Deserialize<'de> for Step {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct StepObject {
            command: String,
            #[serde(deserialize_with = "deserialize_params")]
            params: Value,
            revision: u64,
        }

        struct StepVisitor;

        impl<'de> serde::de::Visitor<'de> for StepVisitor {
            type Value = Step;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a command recording step object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                let raw = StepObject::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                Ok(Step { command: raw.command, params: raw.params, revision: raw.revision })
            }
        }

        deserializer.deserialize_map(StepVisitor)
    }
}

#[derive(Debug, Serialize)]
struct Script {
    command_api_version: u32,
    base_revision: u64,
    base_sha256: String,
    result_sha256: String,
    /// The recording's random object-identity seed, as 64 lowercase hex digits.
    id_seed: String,
    steps: Vec<Step>,
}

/// Encode an identity seed as 64 lowercase hex digits.
fn seed_hex(seed: &[u8; 32]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(64);
    for byte in seed {
        text.push(char::from(DIGITS[usize::from(byte >> 4)]));
        text.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    text
}

/// Decode exactly 64 lowercase hex digits; anything else is not a seed this build wrote.
fn parse_seed(text: &str) -> Option<[u8; 32]> {
    let value = |digit: u8| match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    };
    let digits = text.as_bytes();
    if digits.len() != 64 {
        return None;
    }
    let mut seed = [0; 32];
    for (index, byte) in seed.iter_mut().enumerate() {
        *byte = (value(digits[2 * index])? << 4) | value(digits[2 * index + 1])?;
    }
    Some(seed)
}

impl<'de> Deserialize<'de> for Script {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct ScriptObject {
            command_api_version: u32,
            base_revision: u64,
            base_sha256: String,
            result_sha256: String,
            id_seed: String,
            steps: Vec<Step>,
        }

        struct ScriptVisitor;

        impl<'de> serde::de::Visitor<'de> for ScriptVisitor {
            type Value = Script;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a command recording script object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                let raw = ScriptObject::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                Ok(Script {
                    command_api_version: raw.command_api_version,
                    base_revision: raw.base_revision,
                    base_sha256: raw.base_sha256,
                    result_sha256: raw.result_sha256,
                    id_seed: raw.id_seed,
                    steps: raw.steps,
                })
            }
        }

        deserializer.deserialize_map(ScriptVisitor)
    }
}

#[derive(Debug, Default)]
struct State {
    base: Option<Arc<Project>>,
    steps: Vec<Step>,
    error: Option<String>,
}

/// Small, in-memory observer. The editor thread does not encode documents or write files.
#[derive(Debug)]
pub struct Capture {
    base_revision: u64,
    /// Random per recording, so recorded edits still get unpredictable object IDs; `None` only
    /// when the system generator failed, which also makes the capture non-exportable.
    id_seed: Option<[u8; 32]>,
    state: Mutex<State>,
}

impl Capture {
    /// Create a recorder with the revision at which it will be attached to an open project.
    pub fn new(base_revision: u64) -> Self {
        let mut seed = [0; 32];
        let id_seed = id_entropy::fill(&mut seed).is_ok().then_some(seed);
        let error = id_seed.is_none().then(|| "Command recording could not create its object identity seed.".to_owned());
        Self { base_revision, id_seed, state: Mutex::new(State { error, ..State::default() }) }
    }

    /// Freeze an exact base, command sequence and end snapshot for off-thread export. A missing
    /// event, unsupported edit, empty recording or subsequent history root invalidates the script.
    pub fn finish(&self, end: Arc<Project>, revision: u64) -> Result<Recording, String> {
        let mut state = self.state.lock().map_err(|_| "Command recording is unavailable")?;
        if let Some(error) = &state.error {
            return Err(error.clone());
        }
        if state.steps.last().map(|step| step.revision) != Some(revision) {
            return Err("No complete command sequence was recorded.".into());
        }
        let id_seed = self.id_seed.ok_or("Command recording could not create its object identity seed.")?;
        let base = state.base.take().ok_or("Recording has no open project")?;
        Ok(Recording { base, base_revision: self.base_revision, id_seed, steps: std::mem::take(&mut state.steps), end })
    }
}

impl CommandRecordingObserver for Capture {
    /// The first opening is the replay base. Later opens or save metadata changes cannot be
    /// reconstructed as project commands and invalidate this capture.
    fn opened(&self, project: Arc<Project>) {
        if let Ok(mut state) = self.state.lock() {
            if state.base.is_none() {
                state.base = Some(project);
            } else {
                state.error.get_or_insert_with(|| "The project or its saved metadata changed during recording.".into());
            }
        }
    }

    /// Record only accepted edits, in order. Unsupported edits poison the whole recording so
    /// an export never looks complete after silently skipping a document change.
    fn committed(&self, command: &str, params: Option<&Value>, revision: u64) {
        let Ok(mut state) = self.state.lock() else { return };
        if state.error.is_some() {
            return;
        }
        let Some(params) = params.and_then(|params| capture_params(command, params)) else {
            state.error = Some(format!("Command `{command}` is not supported in a recording."));
            return;
        };
        if state.steps.len() == MAX_STEPS {
            state.error = Some("Command recording exceeds 256 edits.".into());
        } else {
            state.steps.push(Step { command: command.to_owned(), params, revision });
        }
    }

    /// Seed only the commands a recording can replay; every other command keeps the system
    /// generator (and makes the capture non-exportable anyway).
    fn id_seed(&self, command: &str) -> Option<[u8; 32]> {
        self.id_seed.filter(|_| supports(command))
    }
}

/// A finished recording ready for export. It holds only the two snapshots, not each intermediate file.
#[derive(Debug)]
pub struct Recording {
    base: Arc<Project>,
    base_revision: u64,
    id_seed: [u8; 32],
    steps: Vec<Step>,
    end: Arc<Project>,
}

impl Recording {
    /// Re-run the captured steps on the exact base before writing anything. A sequence that uses
    /// Undo from before recording, differs in output or fails validation never produces a script.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let script = Script {
            command_api_version: COMMAND_API_VERSION,
            base_revision: self.base_revision,
            base_sha256: digest(&encode_packed(self.base.clone())?),
            result_sha256: digest(&encode_packed(self.end.clone())?),
            id_seed: seed_hex(&self.id_seed),
            steps: self.steps.clone(),
        };
        replay(&script, self.base.clone())?;
        let mut bytes = serde_json::to_vec(&script).map_err(io_error)?;
        if bytes.len() >= MAX_SCRIPT_BYTES {
            return Err("Command recording exceeds its byte limit.".into());
        }
        bytes.push(b'\n');
        write_new(path, &bytes)
    }
}

/// Read the script and original project without changing either. Publish a portable .pc archive
/// at a new destination only after version, command, revision and archive-hash validation.
pub fn replay_file(source: &Path, recording: &Path, destination: &Path) -> Result<(), String> {
    if !destination.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("pc")) {
        return Err("Choose a new .pc archive as the replay destination.".into());
    }
    let mut bytes = Vec::new();
    File::open(recording).map_err(io_error)?.take(MAX_SCRIPT_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(io_error)?;
    if bytes.len() > MAX_SCRIPT_BYTES {
        return Err("Command recording exceeds its byte limit.".into());
    }
    let script = serde_json::from_slice(&bytes).map_err(io_error)?;
    let result = replay(&script, super::preview(source)?)?;
    write_new(destination, &result)
}

/// Use the ordinary engine handlers and require every recorded revision to be reached. No
/// relaxed parameter checks or regenerated addresses are used during replay. Each step draws
/// its new object IDs from the same seeded stream it used while recording.
fn replay(script: &Script, base: Arc<Project>) -> Result<Vec<u8>, String> {
    if script.command_api_version != COMMAND_API_VERSION {
        return Err(format!("Command API version {} is not supported by this build.", script.command_api_version));
    }
    if script.steps.is_empty() || script.steps.len() > MAX_STEPS {
        return Err("A command recording must contain 1–256 edits.".into());
    }
    let seed = parse_seed(&script.id_seed).ok_or("Recording identity seed is not valid.")?;
    if digest(&encode_packed(base.clone())?) != script.base_sha256 {
        return Err("Recording base does not match the original project.".into());
    }
    let mut session = Session::for_replay(base, script.base_revision).map_err(io_error)?;
    for (index, step) in script.steps.iter().enumerate() {
        let number = index + 1;
        if !valid_replay_params(&step.command, &step.params) {
            return Err(format!("Recording step {number} is not a supported project edit."));
        }
        let before = session.revision();
        let revision = {
            let _ids = recorded_id_scope(&seed, before, &step.command);
            session.apply(&step.command, &step.params)
        }
        .map_err(|error| format!("Recording step {number}: {error}"))?;
        if revision <= before || revision != step.revision {
            return Err(format!("Recording step {number} did not produce its recorded revision."));
        }
    }
    let bytes = encode_packed(session.snapshot().ok_or("Recording did not leave an open project")?)?;
    if digest(&bytes) != script.result_sha256 {
        return Err("Replayed archive does not match the recorded result.".into());
    }
    Ok(bytes)
}

/// Write beside the destination and install without ever truncating an existing file. A failed
/// write drops the temporary file; a racing destination wins without being replaced.
fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let parent = fs::canonicalize(parent).map_err(io_error)?;
    let name = path.file_name().ok_or("Output path has no filename")?;
    if cfg!(windows) && name.to_str().and_then(super::folder::windows_device_name).is_some() {
        return Err("Choose an output filename that is not a Windows device name.".into());
    }
    let mut file = tempfile::NamedTempFile::new_in(&parent).map_err(io_error)?;
    file.write_all(bytes).and_then(|()| file.as_file().sync_all()).map_err(io_error)?;
    file.persist_noclobber(parent.join(name)).map_err(|failure| {
        if failure.error.kind() == std::io::ErrorKind::AlreadyExists { "The output file already exists.".to_owned() } else { io_error(failure) }
    })?;
    Ok(())
}

/// Hash the actual deterministic native archive bytes rather than a rendered model or summary.
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Surface an encoding, validation or I/O error without substituting a partial script.
fn io_error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Capture starts after the synthetic project exists, just as it does in the editor.
    fn fixture() -> (Session, Arc<Capture>) {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Fixture"})).unwrap();
        let capture = Arc::new(Capture::new(session.revision()));
        session.observe_command_recording(Some(capture.clone()));
        (session, capture)
    }

    /// Replay checks the supplied base and exact archive hash and never clobbers a destination.
    #[test]
    fn replay_checks_both_hashes_and_preserves_existing_files() -> Result<(), String> {
        let (mut session, capture) = fixture();
        let base = session.snapshot().unwrap();
        let base_bytes = encode_packed(base.clone())?;
        session.apply("project.rename", &json!({"name":"Edited"})).unwrap();
        let end = session.snapshot().unwrap();
        let recording = capture.finish(end.clone(), session.revision())?;
        let dir = tempfile::tempdir().map_err(io_error)?;
        let source = dir.path().join("base.pc");
        let wrong = dir.path().join("wrong.pc");
        let script = dir.path().join("commands.json");
        let output = dir.path().join("output.pc");
        fs::write(&source, &base_bytes).map_err(io_error)?;
        let expected = encode_packed(end)?;
        fs::write(&wrong, &expected).map_err(io_error)?;
        recording.save(&script)?;
        assert_eq!(replay_file(&wrong, &script, &output).unwrap_err(), "Recording base does not match the original project.");
        assert!(!output.exists());
        let raw = fs::read(&script).map_err(io_error)?;
        let mut changed: Script = serde_json::from_slice(&raw).map_err(io_error)?;
        changed.result_sha256 = "0".repeat(64);
        fs::write(&script, serde_json::to_vec(&changed).map_err(io_error)?).map_err(io_error)?;
        assert_eq!(replay_file(&source, &script, &output).unwrap_err(), "Replayed archive does not match the recorded result.");
        assert!(!output.exists());
        fs::write(&script, &raw).map_err(io_error)?;
        replay_file(&source, &script, &output)?;
        assert_eq!(fs::read(&output).map_err(io_error)?, expected);
        assert_eq!(replay_file(&source, &script, &output).unwrap_err(), "The output file already exists.");
        assert_eq!(fs::read(&output).map_err(io_error)?, expected);
        assert_eq!(fs::read(&source).map_err(io_error)?, base_bytes);
        assert_eq!(fs::read(&script).map_err(io_error)?, raw);
        Ok(())
    }

    /// A script cannot escape the project command subset or use another API version, and a
    /// no-op disguised as a committed step cannot match the recorded revision.
    #[test]
    fn replay_rejects_unavailable_version_commands_and_revisions() -> Result<(), String> {
        let (mut session, capture) = fixture();
        let base = session.snapshot().unwrap();
        let revision = session.revision();
        session.apply("project.rename", &json!({"name":"Edited"})).unwrap();
        let end = session.snapshot().unwrap();
        let recording = capture.finish(end.clone(), session.revision())?;
        let mut script = Script {
            command_api_version: COMMAND_API_VERSION + 1,
            base_revision: revision,
            base_sha256: digest(&encode_packed(base.clone())?),
            result_sha256: digest(&encode_packed(end)?),
            id_seed: seed_hex(&recording.id_seed),
            steps: recording.steps,
        };
        assert!(replay(&script, base.clone()).unwrap_err().contains("is not supported by this build"));
        script.command_api_version = COMMAND_API_VERSION;
        script.steps[0].command = "file.save".into();
        assert_eq!(replay(&script, base.clone()).unwrap_err(), "Recording step 1 is not a supported project edit.");
        script.steps[0].command = "project.rename".into();
        script.steps[0].params = json!({"name":"Fixture"});
        assert_eq!(replay(&script, base).unwrap_err(), "Recording step 1 did not produce its recorded revision.");
        Ok(())
    }

    /// Read-only/refused operations do not consume recording space. An unsupported accepted
    /// edit or a new history root refuses export instead of truncating the recording.
    #[test]
    fn capture_refuses_unsupported_edits_and_new_openings() {
        let (mut session, capture) = fixture();
        assert!(session.apply("project.rename", &json!({"name":""})).unwrap_err().to_string().contains("the name can't be empty"));
        session.apply("project.rename", &json!({"name":"Fixture"})).unwrap();
        assert_eq!(capture.finish(session.snapshot().unwrap(), session.revision()).unwrap_err(), "No complete command sequence was recorded.");
        session.apply("project.new", &json!({"name":"Replacement"})).unwrap();
        assert_eq!(
            capture.finish(session.snapshot().unwrap(), session.revision()).unwrap_err(),
            "Command `project.new` is not supported in a recording."
        );
        let (mut session, capture) = fixture();
        session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":2_540_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        assert_eq!(
            capture.finish(session.snapshot().unwrap(), session.revision()).unwrap_err(),
            "Command `schematic.place_resistor` is not supported in a recording."
        );
        let (mut session, capture) = fixture();
        let snapshot = session.snapshot().unwrap();
        session.open_snapshot(snapshot.clone());
        assert_eq!(capture.finish(snapshot, session.revision()).unwrap_err(), "The project or its saved metadata changed during recording.");
    }

    /// Footprint reference offset takes a nested point object (`{"x_nm": i64, "y_nm": i64}`) and
    /// must capture, export, and replay byte-for-byte while rejecting arbitrary nested objects.
    #[test]
    fn capture_and_replay_support_footprint_reference_offset() -> Result<(), String> {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Fixture","create_board":true})).unwrap();
        session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let project = session.project().unwrap();
        let symbol = project.symbols()[0].id();
        let board = project.board_target().unwrap();
        session
            .apply(
                pcbcraft_engine::PLACE_FOOTPRINT,
                &json!({"board":board.board,"symbol":symbol,"definition":"generic-through-hole-2","pin_1_pad":2,"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
        let footprint = session.project().unwrap().board_view(board).unwrap().footprints().next().unwrap().id.clone();

        let capture = Arc::new(Capture::new(session.revision()));
        session.observe_command_recording(Some(capture.clone()));
        let base_bytes = encode_packed(session.snapshot().unwrap())?;
        session
            .apply(
                pcbcraft_engine::SET_FOOTPRINT_REFERENCE_OFFSET,
                &json!({"board":board.board,"footprint":footprint,"offset":{"x_nm":1_000_000,"y_nm":-1_000_000},"expected_revision":session.revision()}),
            )
            .unwrap();
        let end = session.snapshot().unwrap();
        let expected = encode_packed(end.clone())?;
        let recording = capture.finish(end, session.revision())?;

        let dir = tempfile::tempdir().map_err(io_error)?;
        let source = dir.path().join("base.pc");
        let script = dir.path().join("commands.json");
        let output = dir.path().join("output.pc");
        fs::write(&source, &base_bytes).map_err(io_error)?;
        recording.save(&script)?;
        replay_file(&source, &script, &output)?;
        assert_eq!(fs::read(&output).map_err(io_error)?, expected);
        assert!(!bounded_params(&json!({"offset":{"x_nm":1,"y_nm":2,"extra":3}})));
        assert!(!bounded_params(&json!({"offset":{"x_nm":1,"y_nm":{"nested":2}}})));
        Ok(())
    }

    /// Repeated reference-offset nudges through `NudgeBurst::step` must not coalesce undo
    /// entries while command recording is active, so subsequent `edit.undo` / `edit.redo`
    /// steps match headless replay while non-recording bursts keep coalescing.
    #[test]
    fn nudge_burst_reference_offset_undo_redo_replays_to_same_archive() -> Result<(), String> {
        use pcbcraft_engine::{SET_FOOTPRINT_REFERENCE_OFFSET, board::movement::NudgeBurst, schematic::Point};

        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Fixture","create_board":true})).unwrap();
        session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let project = session.project().unwrap();
        let symbol = project.symbols()[0].id();
        let board = project.board_target().unwrap();
        session
            .apply(
                pcbcraft_engine::PLACE_FOOTPRINT,
                &json!({"board":board.board,"symbol":symbol,"definition":"generic-through-hole-2","pin_1_pad":2,"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
        let footprint = session.project().unwrap().board_view(board).unwrap().footprints().next().unwrap().id.clone();
        let offset_of = |session: &Session| session.project().unwrap().board_view(board).unwrap().footprint(&footprint).unwrap().reference_offset;
        let step_params = |session: &Session, offset: Point| {
            json!({"board":board.board,"footprint":footprint,"offset":offset,"expected_revision":session.revision()})
        };

        // Outside recording, a multi-step nudge burst coalesces into a single Undo entry.
        let initial = offset_of(&session);
        let mut burst = None;
        let pre_1 = Point { x_nm: initial.x_nm + 500_000, y_nm: initial.y_nm };
        let pre_2 = Point { x_nm: initial.x_nm + 1_000_000, y_nm: initial.y_nm };
        NudgeBurst::step(&mut burst, &mut session, SET_FOOTPRINT_REFERENCE_OFFSET, &step_params(&session, pre_1)).map_err(io_error)?;
        NudgeBurst::step(&mut burst, &mut session, SET_FOOTPRINT_REFERENCE_OFFSET, &step_params(&session, pre_2)).map_err(io_error)?;
        assert!(burst.is_some());
        session.apply("edit.undo", &Value::Null).map_err(io_error)?;
        assert_eq!(offset_of(&session), initial, "non-recording burst must undo in one step");
        session.apply("edit.redo", &Value::Null).map_err(io_error)?;
        assert_eq!(offset_of(&session), pre_2);

        // Even with a live burst state carried into recording, recorded nudges stay 1-to-1 with Undo.
        let pre_3 = Point { x_nm: initial.x_nm + 1_500_000, y_nm: initial.y_nm };
        NudgeBurst::step(&mut burst, &mut session, SET_FOOTPRINT_REFERENCE_OFFSET, &step_params(&session, pre_3)).map_err(io_error)?;
        assert!(burst.is_some());

        let capture = Arc::new(Capture::new(session.revision()));
        session.observe_command_recording(Some(capture.clone()));
        let base_bytes = encode_packed(session.snapshot().unwrap())?;
        let s1 = Point { x_nm: pre_3.x_nm + 1_000_000, y_nm: pre_3.y_nm };
        let s2 = Point { x_nm: pre_3.x_nm + 2_000_000, y_nm: pre_3.y_nm };
        let s3 = Point { x_nm: pre_3.x_nm + 3_000_000, y_nm: pre_3.y_nm };
        for next in [s1, s2, s3] {
            NudgeBurst::step(&mut burst, &mut session, SET_FOOTPRINT_REFERENCE_OFFSET, &step_params(&session, next)).map_err(io_error)?;
            assert!(burst.is_none(), "recording must not coalesce nudge bursts");
        }
        session.apply("edit.undo", &Value::Null).map_err(io_error)?;
        assert_eq!(offset_of(&session), s2);
        session.apply("edit.undo", &Value::Null).map_err(io_error)?;
        assert_eq!(offset_of(&session), s1);
        session.apply("edit.redo", &Value::Null).map_err(io_error)?;
        assert_eq!(offset_of(&session), s2);

        let end = session.snapshot().unwrap();
        let expected = encode_packed(end.clone())?;
        let recording = capture.finish(end, session.revision())?;
        session.observe_command_recording(None);

        let dir = tempfile::tempdir().map_err(io_error)?;
        let source = dir.path().join("base.pc");
        let script = dir.path().join("commands.json");
        let output = dir.path().join("output.pc");
        fs::write(&source, &base_bytes).map_err(io_error)?;
        recording.save(&script)?;
        replay_file(&source, &script, &output)?;
        assert_eq!(fs::read(&output).map_err(io_error)?, expected);

        // Once recording stops, subsequent bursts resume coalescing.
        let post_1 = Point { x_nm: s2.x_nm + 500_000, y_nm: s2.y_nm };
        let post_2 = Point { x_nm: s2.x_nm + 1_000_000, y_nm: s2.y_nm };
        NudgeBurst::step(&mut burst, &mut session, SET_FOOTPRINT_REFERENCE_OFFSET, &step_params(&session, post_1)).map_err(io_error)?;
        NudgeBurst::step(&mut burst, &mut session, SET_FOOTPRINT_REFERENCE_OFFSET, &step_params(&session, post_2)).map_err(io_error)?;
        assert!(burst.is_some());
        session.apply("edit.undo", &Value::Null).map_err(io_error)?;
        assert_eq!(offset_of(&session), s2, "post-recording burst must coalesce again");
        Ok(())
    }

    /// A symbol moved into a wire run splits that wire, so the move allocates a new wire UUID.
    /// The recording seeds that allocation: export and replay reproduce the identical archive,
    /// another recording of the same move draws different IDs, and a script whose seed was
    /// changed or is not 64 lowercase hex digits is refused without writing an output.
    #[test]
    fn symbol_moved_into_a_wire_run_replays_its_allocated_ids() -> Result<(), String> {
        let grid = 1_270_000_i64;
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Fixture"})).unwrap();
        let wire = json!({"from":{"x_nm":0,"y_nm":0},"to":{"x_nm":30 * grid,"y_nm":0},"bends":[],"expected_revision":session.revision()});
        session.apply(pcbcraft_engine::DRAW_WIRE, &wire).unwrap();
        let resistor = json!({"definition":"resistor","x_nm":15 * grid,"y_nm":20 * grid,"expected_revision":session.revision()});
        session.apply(pcbcraft_engine::PLACE_SYMBOL, &resistor).unwrap();
        let symbol = session.project().unwrap().symbols()[0].id();
        let base = session.snapshot().unwrap();
        let base_bytes = encode_packed(base.clone())?;
        let base_revision = session.revision();
        let move_params = |expected_revision| json!({"symbol":symbol,"x_nm":15 * grid,"y_nm":0,"expected_revision":expected_revision});

        let record = |session: &mut Session| -> Result<(Recording, Vec<u8>), String> {
            let capture = Arc::new(Capture::new(session.revision()));
            session.observe_command_recording(Some(capture.clone()));
            assert!(session.apply(pcbcraft_engine::MOVE_SYMBOL, &move_params(0)).is_err());
            session.apply(pcbcraft_engine::MOVE_SYMBOL, &move_params(session.revision())).map_err(io_error)?;
            assert_eq!(session.project().unwrap().wires().len(), 2, "the move must split the wire run");
            session.apply("edit.undo", &Value::Null).map_err(io_error)?;
            session.apply("edit.redo", &Value::Null).map_err(io_error)?;
            session.apply("edit.undo", &Value::Null).map_err(io_error)?;
            session.apply(pcbcraft_engine::MOVE_SYMBOL, &move_params(session.revision())).map_err(io_error)?;
            assert_eq!(session.project().unwrap().wires().len(), 2, "the repeated move must split the wire run");
            assert!(!id_entropy::is_seeded(), "the seeded scope ends with the command");
            let end = session.snapshot().unwrap();
            Ok((capture.finish(end.clone(), session.revision())?, encode_packed(end)?))
        };
        let (recording, expected) = record(&mut session)?;
        let mut again = Session::for_replay(base.clone(), base_revision).map_err(io_error)?;
        let (_, other) = record(&mut again)?;
        assert_ne!(expected, other, "each recording draws its own object IDs");

        let dir = tempfile::tempdir().map_err(io_error)?;
        let source = dir.path().join("base.pc");
        let script = dir.path().join("commands.json");
        let output = dir.path().join("output.pc");
        fs::write(&source, &base_bytes).map_err(io_error)?;
        recording.save(&script)?;
        replay_file(&source, &script, &output)?;
        assert_eq!(fs::read(&output).map_err(io_error)?, expected);

        let mut changed: Script = serde_json::from_slice(&fs::read(&script).map_err(io_error)?).map_err(io_error)?;
        let seed = changed.id_seed.clone();
        assert!(parse_seed(&seed).is_some());
        let tampered = dir.path().join("tampered.json");
        let replayed = dir.path().join("tampered.pc");
        for (bad, error) in [
            ("0".repeat(64), "Replayed archive does not match the recorded result."),
            ("A".repeat(64), "Recording identity seed is not valid."),
            ("g".repeat(64), "Recording identity seed is not valid."),
            (seed[..62].to_owned(), "Recording identity seed is not valid."),
            (format!("{seed}00"), "Recording identity seed is not valid."),
        ] {
            changed.id_seed = bad;
            fs::write(&tampered, serde_json::to_vec(&changed).map_err(io_error)?).map_err(io_error)?;
            assert_eq!(replay_file(&source, &tampered, &replayed).unwrap_err(), error);
            assert!(!replayed.exists());
        }
        Ok(())
    }

    /// Raw-text script decoding refuses positional arrays, unknown fields, duplicate keys
    /// (on Script, Step, params, and nested point objects), malformed JSON, and >1 MiB scripts.
    #[test]
    fn replay_file_rejects_malformed_positional_unknown_duplicate_and_oversized_scripts() -> Result<(), String> {
        let (mut session, capture) = fixture();
        let base_bytes = encode_packed(session.snapshot().unwrap())?;
        let base_revision = session.revision();
        session.apply("project.rename", &json!({"name":"Edited"})).unwrap();
        let end = session.snapshot().unwrap();
        let result_revision = session.revision();
        let base_sha = digest(&base_bytes);
        let result_sha = digest(&encode_packed(end.clone())?);
        let _ = capture.finish(end, result_revision)?;

        let dir = tempfile::tempdir().map_err(io_error)?;
        let source = dir.path().join("base.pc");
        let script = dir.path().join("commands.json");
        let output = dir.path().join("output.pc");
        fs::write(&source, &base_bytes).map_err(io_error)?;

        let seed = "0".repeat(64);
        let cases = [
            (
                format!(
                    r#"[{COMMAND_API_VERSION},{base_revision},"{base_sha}","{result_sha}","{seed}",[{{"command":"project.rename","params":{{"name":"Edited"}},"revision":{result_revision}}}]]"#
                ),
                "a command recording script object",
            ),
            (
                format!(
                    r#"{{"command_api_version":{COMMAND_API_VERSION},"base_revision":{base_revision},"base_sha256":"{base_sha}","result_sha256":"{result_sha}","id_seed":"{seed}","steps":[["project.rename",{{"name":"Edited"}},{result_revision}]]}}"#
                ),
                "a command recording step object",
            ),
            (
                format!(
                    r#"{{"command_api_version":{COMMAND_API_VERSION},"base_revision":{base_revision},"base_sha256":"{base_sha}","result_sha256":"{result_sha}","steps":[]}}"#
                ),
                "missing field `id_seed`",
            ),
            (
                format!(
                    r#"{{"command_api_version":{COMMAND_API_VERSION},"base_revision":{base_revision},"base_sha256":"{base_sha}","result_sha256":"{result_sha}","id_seed":"{seed}","id_seed":"{seed}","steps":[]}}"#
                ),
                "duplicate field `id_seed`",
            ),
            (
                format!(
                    r#"{{"command_api_version":{COMMAND_API_VERSION},"base_revision":{base_revision},"base_sha256":"{base_sha}","result_sha256":"{result_sha}","id_seed":"{seed}","extra":1,"steps":[]}}"#
                ),
                "unknown field `extra`",
            ),
            (
                format!(
                    r#"{{"command_api_version":{COMMAND_API_VERSION},"base_revision":{base_revision},"base_sha256":"{base_sha}","result_sha256":"{result_sha}","id_seed":"{seed}","steps":[{{"command":"project.rename","params":{{"name":"Edited"}},"revision":{result_revision},"extra":1}}]}}"#
                ),
                "unknown field `extra`",
            ),
            (
                format!(
                    r#"{{"command_api_version":{COMMAND_API_VERSION},"command_api_version":{COMMAND_API_VERSION},"base_revision":{base_revision},"base_sha256":"{base_sha}","result_sha256":"{result_sha}","id_seed":"{seed}","steps":[]}}"#
                ),
                "duplicate field `command_api_version`",
            ),
            (
                format!(
                    r#"{{"command_api_version":{COMMAND_API_VERSION},"base_revision":{base_revision},"base_sha256":"{base_sha}","result_sha256":"{result_sha}","id_seed":"{seed}","steps":[{{"command":"project.rename","command":"project.rename","params":{{"name":"Edited"}},"revision":{result_revision}}}]}}"#
                ),
                "duplicate field `command`",
            ),
            (
                format!(
                    r#"{{"command_api_version":{COMMAND_API_VERSION},"base_revision":{base_revision},"base_sha256":"{base_sha}","result_sha256":"{result_sha}","id_seed":"{seed}","steps":[{{"command":"project.rename","params":{{"name":"A","name":"B"}},"revision":{result_revision}}}]}}"#
                ),
                "duplicate field `name`",
            ),
            (
                format!(
                    r#"{{"command_api_version":{COMMAND_API_VERSION},"base_revision":{base_revision},"base_sha256":"{base_sha}","result_sha256":"{result_sha}","id_seed":"{seed}","steps":[{{"command":"pcb.set_footprint_reference_offset","params":{{"offset":{{"x_nm":1,"x_nm":2,"y_nm":0}}}},"revision":{result_revision}}}]}}"#
                ),
                "duplicate field `x_nm`",
            ),
            ("{not valid json".to_owned(), "key must be a string"),
        ];

        for (raw, expected) in cases {
            fs::write(&script, raw.as_bytes()).map_err(io_error)?;
            let err = replay_file(&source, &script, &output).unwrap_err();
            assert!(err.contains(expected), "expected `{expected}` in `{err}`");
            assert!(!output.exists());
        }

        fs::write(&script, vec![b' '; MAX_SCRIPT_BYTES + 1]).map_err(io_error)?;
        assert_eq!(replay_file(&source, &script, &output).unwrap_err(), "Command recording exceeds its byte limit.");
        assert!(!output.exists());
        Ok(())
    }

    /// Every valid Unicode project name up to the engine character limit is captured in
    /// normalized form and replays to the identical packed archive, while replay rejects
    /// overlong, untrimmed, empty, control-character or extra-key rename parameters.
    #[test]
    fn capture_and_replay_support_unicode_project_names_across_byte_boundaries() -> Result<(), String> {
        let (mut session, capture) = fixture();
        let base = session.snapshot().unwrap();
        let base_bytes = encode_packed(base.clone())?;
        let base_revision = session.revision();

        let exact_256 = "é".repeat(128);
        assert_eq!(exact_256.len(), 256);
        let over_256 = "é".repeat(129);
        assert_eq!(over_256.len(), 258);
        let max_utf8 = "😀".repeat(MAX_PROJECT_NAME_CHARS);
        assert_eq!(max_utf8.len(), MAX_RENAME_BYTES);
        let padded_max_utf8 = format!("   {max_utf8}   ");

        for name in [&exact_256, &over_256, &padded_max_utf8] {
            session.apply("project.rename", &json!({"name": name})).unwrap();
        }
        assert_eq!(session.project().unwrap().name, max_utf8);
        let end = session.snapshot().unwrap();
        let expected = encode_packed(end.clone())?;
        let recording = capture.finish(end, session.revision())?;

        let dir = tempfile::tempdir().map_err(io_error)?;
        let source = dir.path().join("base.pc");
        let script = dir.path().join("commands.json");
        let output = dir.path().join("output.pc");
        fs::write(&source, &base_bytes).map_err(io_error)?;
        recording.save(&script)?;

        let saved: Value = serde_json::from_slice(&fs::read(&script).map_err(io_error)?).map_err(io_error)?;
        assert_eq!(saved["steps"][0]["params"], json!({"name": exact_256}));
        assert_eq!(saved["steps"][1]["params"], json!({"name": over_256}));
        assert_eq!(saved["steps"][2]["params"], json!({"name": max_utf8}));

        replay_file(&source, &script, &output)?;
        assert_eq!(fs::read(&output).map_err(io_error)?, expected);

        let rejected_params = [
            json!({"name": "a".repeat(MAX_PROJECT_NAME_CHARS + 1)}),
            json!({"name": "😀".repeat(MAX_PROJECT_NAME_CHARS + 1)}),
            json!({"name": format!("  {exact_256}  ")}),
            json!({"name": "Bad\nName"}),
            json!({"name": ""}),
            json!({"name": "Valid", "extra": 1}),
        ];
        for bad in rejected_params {
            assert!(!valid_replay_params("project.rename", &bad), "expected replay rejection for {bad}");
            let invalid = Script {
                command_api_version: COMMAND_API_VERSION,
                base_revision,
                base_sha256: digest(&base_bytes),
                result_sha256: digest(&expected),
                id_seed: "0".repeat(64),
                steps: vec![Step { command: "project.rename".into(), params: bad, revision: base_revision + 1 }],
            };
            assert_eq!(replay(&invalid, base.clone()).unwrap_err(), "Recording step 1 is not a supported project edit.");
        }
        Ok(())
    }
}
