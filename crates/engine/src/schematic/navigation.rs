//! Read-only canvas destinations for schematic objects addressed by UUID or sheet target.

use crate::{Project, SheetTarget, identity::Kind, schematic::Point};
use serde::{Deserialize, Serialize};

/// A canvas-selectable schematic object on a sheet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum Target {
    Symbol(String),
    NetLabel(String),
    Port(u64),
    SheetSymbol(u64),
    Wire(String),
    Text(String),
}

/// Resolved sheet, selectable target and anchor point on a schematic sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub sheet: SheetTarget,
    pub target: Target,
    pub at: Point,
}

/// Resolve a live symbol placement, authored net label, hierarchical port, sheet symbol or wire
/// by UUID to its sheet, selectable target and anchor. Project-level part IDs do not name a
/// particular placement of a multi-unit part. An unknown, stale or unsupported object has no
/// canvas destination.
pub fn locate_destination(project: &Project, uuid: uuid::Uuid) -> Option<Destination> {
    let (kind, ordinal) = project.resolve_object_uuid(uuid)?;
    let sheet = project.sheets.iter().find(|sheet| match kind {
        Kind::Symbol => sheet.symbols.iter().any(|symbol| symbol.ordinal == ordinal),
        Kind::NetLabel => sheet.net_labels.iter().any(|label| label.id == ordinal),
        Kind::Port => sheet.labels.iter().any(|label| label.id == ordinal),
        Kind::SheetSymbol => sheet.subsheets.iter().any(|block| block.id == ordinal),
        Kind::Wire => sheet.wires.iter().any(|wire| wire.ordinal == ordinal),
        _ => false,
    })?;
    let sheet_target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
    let target = match kind {
        Kind::Symbol => Target::Symbol(crate::schematic::symbol_id(ordinal)),
        Kind::NetLabel => Target::NetLabel(format!("net-label-{ordinal}")),
        Kind::Port => Target::Port(ordinal),
        Kind::SheetSymbol => Target::SheetSymbol(ordinal),
        Kind::Wire => Target::Wire(format!("wire-{ordinal}")),
        _ => return None,
    };
    locate_object(project, sheet_target, &target)
}

/// Resolve a live symbol placement, authored net label or port UUID to its sheet and anchor.
/// Retained for callers that restrict resolution to those three object kinds.
pub fn locate(project: &Project, uuid: uuid::Uuid) -> Option<(SheetTarget, Point)> {
    let destination = locate_destination(project, uuid)?;
    matches!(destination.target, Target::Symbol(_) | Target::NetLabel(_) | Target::Port(_))
        .then_some((destination.sheet, destination.at))
}

/// Resolve any live schematic target (including counter-addressed free text notes) on its sheet
/// to a canvas destination. Stale or deleted objects return None.
pub fn locate_object(project: &Project, sheet_target: SheetTarget, target: &Target) -> Option<Destination> {
    let sheet = project.for_sheet(sheet_target)?;
    let at = match target {
        Target::Symbol(id) => sheet.symbols().iter().find(|symbol| symbol.id() == *id)?.position,
        Target::NetLabel(id) => sheet.net_labels().iter().find(|label| label.object_id() == *id)?.at,
        Target::Port(id) => sheet.hierarchical_labels().iter().find(|label| label.id == *id)?.at,
        Target::SheetSymbol(id) => sheet.sheet_symbols().iter().find(|block| block.id == *id)?.at,
        Target::Wire(id) => {
            let wire = sheet.wires().iter().find(|wire| wire.id() == *id)?;
            sheet.wire_path(wire).into_iter().next()?
        }
        Target::Text(id) => sheet.texts().iter().find(|text| text.object_id() == *id)?.at,
    };
    Some(Destination { sheet: sheet_target, target: target.clone(), at })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Session, hierarchy, net_labels, sheet_text};
    use serde_json::json;

    /// A net label and a port have distinct identities and anchors. Deleting one leaves no
    /// destination for its former ID while the other can still be revealed. Free text notes
    /// resolve through `locate_object` until deleted.
    #[test]
    fn named_anchors_and_notes_resolve_until_deleted() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Named anchors"})).unwrap();
        let revision = session.revision();
        session.apply(net_labels::ADD, &json!({"name":"Signal","style":"local","x_nm":1_270_000,"y_nm":0,"expected_revision":revision})).unwrap();
        let revision = session.revision();
        session
            .apply(hierarchy::ADD_LABEL, &json!({"name":"Signal","direction":"input","x_nm":0,"y_nm":2_540_000,"expected_revision":revision}))
            .unwrap();
        let revision = session.revision();
        session.apply(sheet_text::ADD, &json!({"text":"Check 10k pullup","x_nm":5_080_000,"y_nm":-2_540_000,"expected_revision":revision})).unwrap();
        let project = session.project().unwrap();
        let sheet = project.sheet_target();
        let net = &project.net_labels[0];
        let port = &project.labels[0];
        let note = &project.texts()[0];
        let net_id = project.object_uuid(Kind::NetLabel, net.id).unwrap();
        let port_id = project.object_uuid(Kind::Port, port.id).unwrap();
        let note_id = note.object_id();
        let port_point = Point { x_nm: 0, y_nm: 2_540_000 };
        let note_point = Point { x_nm: 5_080_000, y_nm: -2_540_000 };
        assert_eq!(locate(project, net_id), Some((sheet, Point { x_nm: 1_270_000, y_nm: 0 })));
        assert_eq!(locate(project, port_id), Some((sheet, port_point)));
        assert_eq!(
            locate_destination(project, net_id),
            Some(Destination { sheet, target: Target::NetLabel(net.object_id()), at: Point { x_nm: 1_270_000, y_nm: 0 } })
        );
        assert_eq!(
            locate_destination(project, port_id),
            Some(Destination { sheet, target: Target::Port(port.id), at: port_point })
        );
        assert_eq!(
            locate_object(project, sheet, &Target::Text(note_id.clone())),
            Some(Destination { sheet, target: Target::Text(note_id.clone()), at: note_point })
        );
        let revision = session.revision();
        session.apply(net_labels::DELETE, &json!({"id":net_id.to_string(),"expected_revision":revision})).unwrap();
        let revision = session.revision();
        session.apply(sheet_text::DELETE, &json!({"id":note_id,"expected_revision":revision})).unwrap();
        let project = session.project().unwrap();
        assert_eq!(locate(project, net_id), None);
        assert_eq!(locate_destination(project, net_id), None);
        assert_eq!(locate_object(project, sheet, &Target::Text(note_id)), None);
        assert_eq!(locate(project, port_id), Some((sheet, port_point)));
    }
}
