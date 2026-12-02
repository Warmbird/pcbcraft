//! Ephemeral width-check transport. The editor streams its immutable snapshot; only the worker
//! opens that bundle and runs projection, membership resolution and report assembly.
use super::*;
use crate::persistence::{Documents, DocumentsEncoder, decode_documents};
use std::collections::BTreeMap;

/// Input preparation yields between native encoder batches and between document fragments.
pub struct Upload {
    encoder: Option<Box<DocumentsEncoder>>,
    documents: Documents,
    offset: usize,
}

impl WidthCheckJob {
    /// Start an isolated request without projecting geometry or walking the captured project.
    pub fn worker_upload(&self) -> (String, Upload) {
        let params = json!({"board":self.source.target().board,"bindings":self.bindings});
        let encoder = DocumentsEncoder::new(self.source.snapshot.clone());
        (params.to_string(), Upload { encoder: Some(Box::new(encoder)), documents: Documents::new(), offset: 0 })
    }

    /// The dedicated worker belongs to this request. Keep the editor's captured revision, not
    /// the fresh worker session's opening revision; the host still checks publication authority.
    pub fn worker_response(&self, response: &str) -> Result<Result<Value, CommandError>, String> {
        let response: Result<Value, Refusal> = serde_json::from_str(response).map_err(|e| e.to_string())?;
        Ok(response
            .map(|mut value| {
                value["revision"] = json!(self.source.revision());
                value
            })
            .map_err(|error| match error {
                Refusal::Missing(text) => CommandError::NotFound(text),
                Refusal::Invalid(text) => CommandError::InvalidParams(text),
                Refusal::Unavailable(text) => CommandError::Unavailable(text),
            }))
    }
}

impl Upload {
    /// Do one batch of up to 32 encoder units or send at most 64 KiB to the worker.
    pub fn step(&mut self, send: impl FnOnce(&str, &[u8]) -> Result<(), String>) -> Result<bool, String> {
        if let Some(encoder) = self.encoder.as_mut() {
            if let Some(documents) = encoder.step(32)? {
                self.documents = documents;
                self.encoder = None;
            }
            return Ok(false);
        }
        let Some(entry) = self.documents.first_entry() else { return Ok(true) };
        let data = entry.get();
        let end = (self.offset + 64 * 1024).min(data.len());
        send(entry.key(), &data[self.offset..end])?;
        self.offset = end;
        if end == data.len() {
            entry.remove();
            self.offset = 0;
        }
        Ok(self.documents.is_empty())
    }
}

/// The width comparison itself can return these three refusals after admission.
#[derive(Serialize, Deserialize)]
enum Refusal {
    Missing(String),
    Invalid(String),
    Unavailable(String),
}

/// Worker entry. Document conversion and decoding take place off the editor thread; no
/// persistence or editable session authority is granted to the worker.
pub fn execute(params: &str, documents: &str) -> Result<String, String> {
    let params: Value = serde_json::from_str(params).map_err(|e| e.to_string())?;
    let documents: BTreeMap<String, String> = serde_json::from_str(documents).map_err(|e| e.to_string())?;
    let documents = documents.into_iter().map(|(name, text)| (name, text.into_bytes())).collect();
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(decode_documents(&documents)?);
    let report = reader.impedance_width_check(&params).map_err(|error| match error {
        CommandError::NotFound(text) => Refusal::Missing(text),
        CommandError::InvalidParams(text) => Refusal::Invalid(text),
        CommandError::Unavailable(text) => Refusal::Unavailable(text),
        other => Refusal::Unavailable(other.to_string()),
    });
    serde_json::to_string(&report).map_err(|e| e.to_string())
}
