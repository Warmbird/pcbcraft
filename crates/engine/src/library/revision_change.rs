//! Release metadata that can be captured before a checker runs. It is not checker evidence.
use serde::{Deserialize, Serialize};

/// A revision carries one explicit author-selected reason instead of inferring it from a diff.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Specification,
    Customer,
    ObsolescenceSourcing,
    ErrorFix,
    Other,
}

/// Immutable descriptive metadata for a single native revision.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub reason: Reason,
    pub note: String,
}

const RECORD_FORMAT: &str = "pcbcraft-library-release/1";
/// An explicit opted-in source record, stored atomically with the exact native document.
pub(crate) const SUFFIX: &str = ".pcrelease.json";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    format: String,
    change: Change,
    // Keep raw native text. Deserializing it as a JSON Value here could silently collapse
    // duplicate keys and bypass the existing native record's parser and validation rules.
    native: String,
}

impl Change {
    /// Bound authored explanations. An empty, padded or control-bearing note is not a reason.
    pub fn validate(&self) -> Result<(), String> {
        super::check_text("change note", &self.note, 1024)
    }

    /// Encode one portable release record for later preparation. This only validates the note
    /// and byte boundary; it does not resolve references, check a drawing or publish any file.
    pub fn encode_record(&self, native: &str) -> Result<String, String> {
        self.validate()?;
        if native.len() > super::sources::MAX_FILE_BYTES {
            return Err("Native release content exceeds the source file limit.".into());
        }
        let record = Record { format: RECORD_FORMAT.into(), change: self.clone(), native: native.into() };
        let text = serde_json::to_string(&record).map_err(|error| error.to_string())? + "\n";
        if text.len() > super::sources::MAX_FILE_BYTES {
            return Err("Release record exceeds the source file limit.".into());
        }
        Ok(text)
    }
}

/// Unwrap metadata without asserting that the supplied record passed any check. The caller must
/// still pass the returned native bytes to its ordinary typed parser.
pub(crate) fn decode_record(text: &str) -> Result<(Change, String), String> {
    let record: Record = serde_json::from_str(text).map_err(|error| error.to_string())?;
    if record.format != RECORD_FORMAT {
        return Err("Unsupported library release record format.".into());
    }
    record.change.validate()?;
    Ok((record.change, record.native))
}
