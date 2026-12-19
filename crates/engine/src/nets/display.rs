//! Read-only net presentation. Neither generated text nor collision suffixes are electrical authority.
use super::{Anchor, AnchorKind};
use crate::{
    Project,
    schematic::{Connectivity, WireEndpoint},
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Encode presentation tokens byte-for-byte, including punctuation and non-ASCII text.
pub fn token(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut result = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'+') {
            result.push(char::from(byte));
        } else {
            result.push('%');
            result.push(char::from(HEX[usize::from(byte >> 4)]));
            result.push(char::from(HEX[usize::from(byte & 15)]));
        }
    }
    result
}

/// Precompute full occurrence paths in resumable batches using indexed parent links.
/// The supported hierarchy has one occurrence per sheet.
async fn sheet_paths_batched(project: &Project, batch: &mut crate::erc::Batch) -> HashMap<uuid::Uuid, String> {
    let mut names: HashMap<uuid::Uuid, &str> = HashMap::with_capacity(project.sheets.len());
    let mut parents: HashMap<uuid::Uuid, uuid::Uuid> = HashMap::new();
    for sheet in project.sheets.iter() {
        batch.item().await;
        names.entry(sheet.sheet_id).or_insert(sheet.sheet_name.as_str());
        for block in sheet.subsheets.iter() {
            batch.item().await;
            parents.entry(block.child).or_insert(sheet.sheet_id);
        }
    }
    let mut resolved: HashMap<uuid::Uuid, String> = HashMap::with_capacity(project.sheets.len());
    for sheet in project.sheets.iter() {
        batch.item().await;
        let mut segments = Vec::new();
        let mut current = sheet.sheet_id;
        let mut visited = HashSet::new();
        while visited.insert(current) {
            let Some(name) = names.get(&current) else {
                break;
            };
            segments.push(token(name));
            let Some(&parent) = parents.get(&current) else {
                break;
            };
            current = parent;
        }
        segments.reverse();
        resolved.insert(sheet.sheet_id, segments.join("/"));
    }
    resolved
}

/// Use the same naming pass for synchronous topology transactions and ERC.
pub(crate) fn assign(project: &Project, graph: &mut Connectivity) {
    crate::erc::finish(assign_batched(project, graph, &mut crate::erc::Batch::default()));
}

/// Derive all primary names together so qualification is project-wide, before sheet projection.
/// Stored net numbers own generated names. Legacy graphs project the same numbers that their
/// next topology transaction will adopt, without mutating the document during inspection.
/// Yields at cooperative batch boundaries so cold ERC preparation and lazy conflict naming
/// do not block browser frames or cancellation.
pub(crate) async fn assign_batched(project: &Project, graph: &mut Connectivity, batch: &mut crate::erc::Batch) {
    let sheet_paths = sheet_paths_batched(project, batch).await;
    let mut endpoints = BTreeMap::new();
    let mut connected_symbols = BTreeSet::new();
    for net in &graph.nets {
        for terminal in net {
            batch.item().await;
            connected_symbols.insert(terminal.symbol);
        }
    }
    let mut named = BTreeMap::new();
    let scope = project.net_scope();
    for sheet in project.sheets() {
        batch.item().await;
        let Some(own) = project.for_sheet(sheet.target) else { continue };
        let Some(occurrence) = project.sheet_occurrence(sheet.target) else { continue };
        let sheet_path = sheet_paths.get(&sheet.target.id()).cloned().unwrap_or_default();
        for label in own.net_labels() {
            batch.item().await;
            if label.style.contact() {
                named.insert(WireEndpoint::NetLabel(label.id), own.resolved_net_name(&label.name).into_owned());
            }
        }
        for label in own.hierarchical_labels() {
            batch.item().await;
            named.insert(WireEndpoint::Label(label.id), own.resolved_net_name(&label.name).into_owned());
        }
        for (end, name, _) in own.power_terminals() {
            batch.item().await;
            named.insert(end, own.resolved_net_name(name).into_owned());
        }
        for symbol in own.symbols() {
            batch.item().await;
            if !connected_symbols.contains(&symbol.ordinal) || !project.components.contains_key(&symbol.component) {
                continue;
            }
            for terminal in symbol.terminals() {
                batch.item().await;
                if graph.net_index_for(terminal).is_none() {
                    continue;
                }
                let anchor = Anchor {
                    kind: AnchorKind::Terminal,
                    project: project.id,
                    scope,
                    occurrence: uuid::Uuid::nil(),
                    object: symbol.component,
                    terminal: terminal.number().into(),
                };
                endpoints.insert(WireEndpoint::Terminal(terminal), (anchor, sheet_path.clone()));
            }
        }
        for (end, _) in own.hierarchy_endpoints().chain(own.junctions().map(|(id, at)| (WireEndpoint::Junction(id), at))) {
            batch.item().await;
            let (kind, object) = match end {
                WireEndpoint::NetLabel(id) => (AnchorKind::Label, id),
                WireEndpoint::Label(id) => (AnchorKind::Port, id),
                WireEndpoint::SheetPin(_) => continue,
                WireEndpoint::Junction(id) => (AnchorKind::Junction, id),
                WireEndpoint::Terminal(_) => continue,
            };
            endpoints.entry(end).or_insert_with(|| {
                (Anchor { kind, project: project.id, scope, occurrence: occurrence.id, object, terminal: String::new() }, sheet_path.clone())
            });
        }
    }
    // A parent sheet pin is another drawing of its child's port, not a second scoped anchor.
    for sheet in project.sheets.iter() {
        batch.item().await;
        for label in sheet.labels.iter() {
            batch.item().await;
            if let Some(port) = endpoints.get(&WireEndpoint::Label(label.id)).cloned() {
                endpoints.insert(WireEndpoint::SheetPin(label.id), port);
            }
        }
    }
    let mut addresses = Vec::with_capacity(graph.nets.len());
    let mut paths = Vec::with_capacity(graph.nets.len());
    let mut primaries = Vec::with_capacity(graph.nets.len());
    let mut fallback = Vec::with_capacity(graph.nets.len());
    let mut groups = Vec::with_capacity(graph.nets.len());
    for index in 0..graph.nets.len() {
        batch.item().await;
        let mut anchors = BTreeMap::<Anchor, String>::new();
        for end in graph.endpoints(index) {
            batch.item().await;
            if let Some((anchor, path)) = endpoints.get(&end) {
                anchors
                    .entry(anchor.clone())
                    .and_modify(|current| {
                        if path < current {
                            *current = path.clone();
                        }
                    })
                    .or_insert_with(|| path.clone());
            }
        }
        groups.push(anchors);
    }
    let mut networks = Vec::with_capacity(groups.len());
    for (index, anchors) in groups.iter().enumerate() {
        batch.item().await;
        let mut net_anchors = BTreeSet::new();
        for anchor in anchors.keys() {
            batch.item().await;
            if anchor.kind != AnchorKind::Junction {
                net_anchors.insert(anchor.clone());
            }
        }
        networks.push(super::graph::Network { anchors: net_anchors, names: graph.net_names(index).iter().cloned().collect() });
    }
    let numbering = super::numbering::plan_batched(&project.net_registry, &networks, batch).await.ok();
    for (index, anchors) in groups.iter().enumerate() {
        batch.item().await;
        let mut terminal = None;
        for anchor in anchors.keys() {
            batch.item().await;
            if anchor.kind == AnchorKind::Terminal && project.components.contains_key(&anchor.object) {
                terminal = Some(anchor);
                break;
            }
        }
        let number = numbering.as_ref().and_then(|plan| plan.networks[index]);
        fallback.push(graph.net_names(index).is_empty() && number.is_none());
        let name =
            graph.net_names(index).iter().min().cloned().or_else(|| number.map(super::numbering::name)).unwrap_or_else(|| "Unconnected".into());
        // Explicit local names retain the occurrence that declares the chosen name, even when
        // hierarchy brings a lower component terminal onto the same resolved network.
        let mut named_anchor = None;
        if let Some(first_name) = graph.net_names(index).first() {
            for end in graph.endpoints(index) {
                batch.item().await;
                if named.get(&end) == Some(first_name)
                    && let Some((anchor, _)) = endpoints.get(&end)
                    && named_anchor.is_none_or(|current| anchor < current)
                {
                    named_anchor = Some(anchor);
                }
            }
        }
        let selected = named_anchor.or(terminal).or_else(|| anchors.keys().next());
        let generated = graph.net_names(index).is_empty() && number.is_some();
        paths.push(if generated { "Generated".into() } else { selected.and_then(|key| anchors.get(key)).cloned().unwrap_or_default() });
        // Generated collision qualifiers depend on the net-owned number, never its current
        // representative component. Authored names retain their scoped anchor address.
        let address = if generated {
            format!("{}:{}", project.id, number.unwrap_or_default()).into_bytes()
        } else {
            anchors.keys().next().and_then(|anchor| anchor.canonical_key().ok()).unwrap_or_default()
        };
        addresses.push(format!("{:x}", Sha256::digest(address)));
        primaries.push(name);
    }
    let qualified = qualify_batched(primaries, paths, addresses, &fallback, batch).await;
    let mut display_names = Vec::with_capacity(qualified.len());
    for (name, is_fallback) in qualified.into_iter().zip(fallback) {
        batch.item().await;
        display_names.push((!is_fallback).then_some(name));
    }
    graph.display_names = display_names;
}

/// Synchronous test wrapper around [`qualify_batched`].
#[cfg(test)]
fn qualify(primary: Vec<String>, paths: Vec<String>, digests: Vec<String>, fallback: &[bool]) -> Vec<String> {
    crate::erc::finish(qualify_batched(primary, paths, digests, fallback, &mut crate::erc::Batch::default()))
}

/// Qualify every colliding primary, then disambiguate equal paths with bounded digest prefixes.
async fn qualify_batched(
    primary: Vec<String>,
    paths: Vec<String>,
    digests: Vec<String>,
    fallback: &[bool],
    batch: &mut crate::erc::Batch,
) -> Vec<String> {
    let mut counts = BTreeMap::<&str, usize>::new();
    for (index, name) in primary.iter().enumerate() {
        batch.item().await;
        if !fallback[index] {
            *counts.entry(name.as_str()).or_default() += 1;
        }
    }
    let mut names = Vec::with_capacity(primary.len());
    for (index, (name, path)) in primary.iter().zip(paths).enumerate() {
        batch.item().await;
        if !fallback[index] && counts[name.as_str()] > 1 {
            names.push(format!("{path}::{name}"));
        } else {
            names.push(name.clone());
        }
    }
    let mut groups = BTreeMap::<&str, Vec<usize>>::new();
    for (index, name) in names.iter().enumerate() {
        batch.item().await;
        if !fallback[index] {
            groups.entry(name.as_str()).or_default().push(index);
        }
    }
    let mut result = names.clone();
    let mut used = BTreeSet::new();
    for (name, indices) in &groups {
        batch.item().await;
        if indices.len() < 2 {
            continue;
        }
        let mut ordered = indices.clone();
        ordered.sort_by(|a, b| digests[*a].cmp(&digests[*b]));
        for (pos, &index) in ordered.iter().enumerate() {
            batch.item().await;
            let prev = pos.checked_sub(1).map(|i| digests[ordered[i]].as_str());
            let next = ordered.get(pos + 1).map(|&i| digests[i].as_str());
            let digest = digests[index].as_str();
            let mut length = 8;
            let candidate = loop {
                let prefix = &digest[..length];
                let candidate = format!("{name}~{prefix}");
                let shared_prefix = prev.is_some_and(|other| &other[..length] == prefix) || next.is_some_and(|other| &other[..length] == prefix);
                if length == 64 || !shared_prefix && !groups.contains_key(candidate.as_str()) && !used.contains(&candidate) {
                    break candidate;
                }
                length += 2;
            };
            used.insert(candidate.clone());
            result[index] = candidate;
        }
    }
    result
}

#[cfg(test)]
mod tests;
