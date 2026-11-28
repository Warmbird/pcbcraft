//! Bounded streaming fallback used only when the unfiltered XML reaches the DOM node limit.

use std::io::{self, Write};

use xml_stream::{
    EmitterConfig,
    reader::{ParserConfig, XmlEvent},
};

use super::xml::MAX_XML_BYTES;
use crate::CommandError;

const MAX_DEPTH: usize = 128;
const MAX_NAMESPACES: usize = 64;

/// Validate the entire stream, retaining all events except same-namespace Step subtrees under CadData.
/// The existing bounded DOM then interprets the retained XML and resolves its stack references.
pub(super) fn without_steps(text: &str) -> Result<String, CommandError> {
    let mut reader = ParserConfig::new()
        .ignore_comments(false)
        .coalesce_characters(false)
        .allow_multiple_root_elements(false)
        .max_entity_expansion_length(0)
        .max_entity_expansion_depth(0)
        .max_data_length(MAX_XML_BYTES)
        .create_reader(text.as_bytes());
    let mut writer = EmitterConfig::new().write_document_declaration(false).create_writer(CappedXml::default());
    let mut root_namespace = None;
    let mut stack_path = [false; 3];
    let mut depth = 0;
    let mut skip_depth = None;
    let mut removed = false;
    loop {
        let event = reader.next().map_err(|_| invalid())?;
        if reader.doctype().is_some() {
            return Err(invalid());
        }
        match &event {
            XmlEvent::StartElement { name, namespace, .. } => {
                if namespace.0.len() > MAX_NAMESPACES {
                    return Err(CommandError::InvalidParams("IPC-2581 input exceeds the XML namespace budget".into()));
                }
                if depth >= MAX_DEPTH {
                    return Err(CommandError::InvalidParams("IPC-2581 input exceeds the XML nesting budget".into()));
                }
                if depth == 0 {
                    root_namespace.clone_from(&name.namespace);
                }
                if depth < stack_path.len() {
                    stack_path[depth] = name.namespace == root_namespace && name.local_name == ["IPC-2581", "Ecad", "CadData"][depth];
                } else if depth == stack_path.len() && stack_path == [true; 3] && name.namespace == root_namespace && name.local_name == "Step" {
                    skip_depth = Some(depth);
                    removed = true;
                }
                depth += 1;
            }
            XmlEvent::EndElement { .. } => {
                depth -= 1;
                if skip_depth == Some(depth) {
                    skip_depth = None;
                    continue;
                }
            }
            XmlEvent::StartDocument { .. } => continue,
            XmlEvent::EndDocument => break,
            _ => {}
        }
        if skip_depth.is_none()
            && let Some(event) = event.as_writer_event()
        {
            writer.write(event).map_err(|_| invalid())?;
        }
    }
    if !removed {
        return Err(invalid());
    }
    String::from_utf8(writer.into_inner().0).map_err(|_| invalid())
}

#[derive(Default)]
struct CappedXml(Vec<u8>);

impl Write for CappedXml {
    /// Bound the retained XML independently; escaping during emission may expand attribute text.
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > MAX_XML_BYTES - self.0.len() {
            return Err(io::Error::other("retained XML byte budget exhausted"));
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }

    /// This in-memory sink has nothing to flush.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Preserve the public refusal category without exposing positions, attribute values or XML excerpts.
fn invalid() -> CommandError {
    CommandError::InvalidParams("IPC-2581 input is not bounded, well-formed XML without a DTD".into())
}
