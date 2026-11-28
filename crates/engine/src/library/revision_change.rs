//! Release metadata that can be captured before a checker runs. It is not checker evidence.
use serde::{Deserialize, Serialize, de};
use std::{fmt, marker::PhantomData};

/// A revision carries one explicit author-selected reason instead of inferring it from a diff.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", try_from = "String")]
pub enum Reason {
    Specification,
    Customer,
    ObsolescenceSourcing,
    ErrorFix,
    Other,
}

impl TryFrom<String> for Reason {
    type Error = &'static str;

    /// Accept the five published string spellings, not externally tagged objects.
    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "specification" => Ok(Self::Specification),
            "customer" => Ok(Self::Customer),
            "obsolescence_sourcing" => Ok(Self::ObsolescenceSourcing),
            "error_fix" => Ok(Self::ErrorFix),
            "other" => Ok(Self::Other),
            _ => Err("release change reason must be specification, customer, obsolescence_sourcing, error_fix or other"),
        }
    }
}

/// Immutable descriptive metadata for a single native revision.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub reason: Reason,
    pub note: String,
}

const RECORD_FORMAT: &str = "pcbcraft-library-release/1";
const RECORD_FORMAT_PREFIX: &str = "pcbcraft-library-release/";
const MAX_NOTE_CHARS: usize = 1024;
/// An explicit opted-in source record, stored atomically with the exact native document.
pub(crate) const SUFFIX: &str = ".pcrelease.json";

/// A record that must be a keyed object, never the positional sequence a derived struct also reads.
/// The key stream still reaches Serde's missing, duplicate and unknown field checks.
struct Keyed<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Keyed<T> {
    /// Refuse arrays and other non-map shapes before decoding the typed record.
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> de::Visitor<'de> for Object<T> {
            type Value = Keyed<T>;

            /// Describe the only allowed shape.
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an object")
            }

            /// Decode the closed typed value directly from its map.
            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(de::value::MapAccessDeserializer::new(map)).map(Keyed)
            }
        }
        deserializer.deserialize_map(Object(PhantomData))
    }
}

/// Decode one required record from its keyed object form.
fn keyed<'de, D: de::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<T, D::Error> {
    Keyed::deserialize(deserializer).map(|Keyed(value)| value)
}

/// Leading or trailing Unicode White_Space or byte-order mark, as in the published schema.
fn is_edge_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{feff}'
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    format: String,
    #[serde(deserialize_with = "keyed")]
    change: Change,
    // Keep raw native text. Deserializing it as a JSON Value here could silently collapse
    // duplicate keys and bypass the existing native record's parser and validation rules.
    native: String,
}

impl Change {
    /// Bound authored explanations. An empty, padded or control-bearing note is not a reason.
    pub fn validate(&self) -> Result<(), String> {
        if self.note.trim_matches(is_edge_whitespace) != self.note || self.note.contains(['\u{2028}', '\u{2029}']) {
            return Err(format!("`change note` must be 1 to {MAX_NOTE_CHARS} characters on one line"));
        }
        super::check_text("change note", &self.note, MAX_NOTE_CHARS)
    }

    /// Encode one portable release record for later preparation. This only validates the note
    /// and byte boundary; it does not resolve references, check a drawing or publish any file.
    pub fn encode_record(&self, native: &str) -> Result<String, String> {
        self.validate()?;
        if native.is_empty() {
            return Err("Release record native content cannot be empty.".into());
        }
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

/// A suffix is not enough to opt in: older sources could use it for ordinary native items.
/// Probe only the discriminator; the full decoder still reports malformed wrapper fields.
pub(crate) fn decode_source_record(file: &str, text: &str) -> Result<Option<(Change, String)>, String> {
    if !file.ends_with(SUFFIX) {
        return Ok(None);
    }
    #[derive(Deserialize)]
    struct Header {
        format: Option<String>,
    }
    let Keyed(header): Keyed<Header> = serde_json::from_str(text).map_err(|error| error.to_string())?;
    if header.format.is_some_and(|format| format.starts_with(RECORD_FORMAT_PREFIX)) { decode_record(text).map(Some) } else { Ok(None) }
}

/// Unwrap metadata without asserting that the supplied record passed any check. The caller must
/// still pass the returned native bytes to its ordinary typed parser.
pub(crate) fn decode_record(text: &str) -> Result<(Change, String), String> {
    if text.len() > super::sources::MAX_FILE_BYTES {
        return Err("Release record exceeds the source file limit.".into());
    }
    let Keyed(record): Keyed<Record> = serde_json::from_str(text).map_err(|error| error.to_string())?;
    if record.format != RECORD_FORMAT {
        return Err("Unsupported library release record format.".into());
    }
    record.change.validate()?;
    if record.native.is_empty() {
        return Err("Release record native content cannot be empty.".into());
    }
    Ok((record.change, record.native))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// Raw release records must be keyed JSON objects with no unknown, duplicate, or invalid fields.
    #[test]
    fn decode_record_refuses_positional_extra_duplicate_and_invalid_inputs() {
        let cases = [
            (r#"["pcbcraft-library-release/1",{"reason":"other","note":"Note"},"{}"]"#, "expected an object"),
            (r#"["pcbcraft-library-release/1",["other","Note"],"{}"]"#, "expected an object"),
            (r#"{"format":"pcbcraft-library-release/1","change":["other","Note"],"native":"{}"}"#, "expected an object"),
            (r#"{"format":"pcbcraft-library-release/1","change":{"reason":{"other":null},"note":"Note"},"native":"{}"}"#, "expected a string"),
            (r#"{"format":"pcbcraft-library-release/1","change":{"reason":"other","note":"Note"},"native":"{}","extra":1}"#, "unknown field"),
            (r#"{"format":"pcbcraft-library-release/1","change":{"reason":"other","note":"Note","extra":1},"native":"{}"}"#, "unknown field"),
            (
                r#"{"format":"pcbcraft-library-release/1","change":{"reason":"other","note":"First","note":"Second"},"native":"{}"}"#,
                "duplicate field",
            ),
            (r#"{"format":"pcbcraft-library-release/1","change":{"reason":"other","note":"Note"},"native":"{}","native":"{}"}"#, "duplicate field"),
            (r#"{"format":"pcbcraft-library-release/1","change":{"reason":"typo","note":"Note"},"native":"{}"}"#, "release change reason"),
            (
                r#"{"format":"pcbcraft-library-release/2","change":{"reason":"other","note":"Note"},"native":"{}"}"#,
                "Unsupported library release record format.",
            ),
            (r#"{"format":"pcbcraft-library-release/1","change":{"reason":"other","note":"Note"},"native":""}"#, "cannot be empty"),
        ];
        for (raw, expected) in cases {
            let error = decode_record(raw).err().unwrap();
            assert!(error.contains(expected), "expected {expected:?} in {error:?} for {raw}");
        }
    }

    #[test]
    fn decode_record_requires_unicode_scalar_notes() {
        let cases: Vec<(String, bool)> = serde_json::from_str(include_str!("../../tests/fixtures/library-release-note-escapes.json")).unwrap();
        for (literal, expected) in cases {
            let raw = format!(r#"{{"format":"{RECORD_FORMAT}","change":{{"reason":"other","note":{literal}}},"native":"{{}}"}}"#);
            assert_eq!(decode_record(&raw).is_ok(), expected, "{literal}");
        }
    }

    /// Pin structural fields and verify the same note cases as the Python schema validator,
    /// plus the UTF-8 byte limit on the encoded native content.
    #[test]
    fn published_schema_matches_decode_record_validation() {
        let schema: Value = serde_json::from_str(include_str!("../../../../docs/schemas/library-release-v1.schema.json")).unwrap();
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["required"], json!(["format", "change", "native"]));
        assert_eq!(schema["properties"]["format"]["const"], RECORD_FORMAT);

        let change_schema = &schema["properties"]["change"];
        assert_eq!(change_schema["type"], "object");
        assert_eq!(change_schema["additionalProperties"], false);
        assert_eq!(change_schema["required"], json!(["reason", "note"]));

        let all_reasons = [Reason::Specification, Reason::Customer, Reason::ObsolescenceSourcing, Reason::ErrorFix, Reason::Other];
        let runtime_reasons: Vec<Value> = all_reasons.iter().map(|reason| serde_json::to_value(reason).unwrap()).collect();
        assert_eq!(change_schema["properties"]["reason"]["enum"], Value::Array(runtime_reasons));

        let note_schema = &change_schema["properties"]["note"];
        assert_eq!(note_schema["type"], "string");
        assert_eq!(note_schema["minLength"], 1);
        assert_eq!(note_schema["maxLength"], MAX_NOTE_CHARS);

        let native_schema = &schema["properties"]["native"];
        assert_eq!(native_schema["type"], "string");
        assert_eq!(native_schema["minLength"], 1);
        assert!(native_schema.get("maxLength").is_none(), "native limit is in bytes, not characters");
        assert!(native_schema["description"].as_str().unwrap().contains(&super::super::sources::MAX_FILE_BYTES.to_string()));

        let notes: Vec<(String, bool)> = serde_json::from_str(include_str!("../../tests/fixtures/library-release-notes.json")).unwrap();
        let bounds = [("é".repeat(MAX_NOTE_CHARS), true), ("é".repeat(MAX_NOTE_CHARS + 1), false)];
        for (note, expected) in notes.into_iter().chain(bounds) {
            let raw = serde_json::to_string(&json!({
                "format": RECORD_FORMAT,
                "change": {"reason": "specification", "note": note},
                "native": "{}"
            }))
            .unwrap();
            assert_eq!(decode_record(&raw).is_ok(), expected, "unexpected decoding result for note {note:?}");
            assert_eq!(Change { reason: Reason::Specification, note }.validate().is_ok(), expected);
        }

        // Multi-byte UTF-8 under MAX_FILE_BYTES chars but over MAX_FILE_BYTES bytes is refused.
        let multibyte_over_bytes = "é".repeat(super::super::sources::MAX_FILE_BYTES / 2 + 1);
        assert!(multibyte_over_bytes.chars().count() < super::super::sources::MAX_FILE_BYTES);
        assert!(multibyte_over_bytes.len() > super::super::sources::MAX_FILE_BYTES);
        let change = Change { reason: Reason::Other, note: "Note".into() };
        assert!(change.encode_record(&multibyte_over_bytes).is_err());
        let raw_over = serde_json::to_string(&json!({
            "format": RECORD_FORMAT,
            "change": {"reason": "other", "note": "Note"},
            "native": multibyte_over_bytes
        }))
        .unwrap();
        assert!(decode_record(&raw_over).is_err());
    }
}
