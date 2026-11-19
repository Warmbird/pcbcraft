//! Read-only canvas destinations for identified schematic objects.

use crate::{Project, SheetTarget, identity::Kind, schematic::Point};

/// Resolve a live symbol placement, authored net label or port to its sheet and anchor.
/// Project-level part IDs do not name a particular placement of a multi-unit part.
/// An unknown, stale or unsupported object has no canvas destination.
pub fn locate(project: &Project, uuid: uuid::Uuid) -> Option<(SheetTarget, Point)> {
    let (kind, ordinal) = project.resolve_object_uuid(uuid)?;
    let sheet = project.sheets.iter().find(|sheet| match kind {
        Kind::Symbol => sheet.symbols.iter().any(|symbol| symbol.ordinal == ordinal),
        Kind::NetLabel => sheet.net_labels.iter().any(|label| label.id == ordinal),
        Kind::Port => sheet.labels.iter().any(|label| label.id == ordinal),
        _ => false,
    })?;
    let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
    let sheet = project.for_sheet(target)?;
    let at = match kind {
        Kind::Symbol => sheet.symbols().get(sheet.symbol_index(ordinal)?)?.position,
        Kind::NetLabel => sheet.net_labels.iter().find(|label| label.id == ordinal)?.at,
        Kind::Port => sheet.labels.iter().find(|label| label.id == ordinal)?.at,
        _ => return None,
    };
    Some((target, at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Session, hierarchy, net_labels};
    use serde_json::json;

    /// A net label and a port have distinct identities and anchors. Deleting one leaves no
    /// destination for its former ID while the other can still be revealed.
    #[test]
    fn named_anchors_resolve_until_deleted() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Named anchors"})).unwrap();
        let revision = session.revision();
        session.apply(net_labels::ADD, &json!({"name":"Signal","style":"local","x_nm":1_270_000,"y_nm":0,"expected_revision":revision})).unwrap();
        let revision = session.revision();
        session
            .apply(hierarchy::ADD_LABEL, &json!({"name":"Signal","direction":"input","x_nm":0,"y_nm":2_540_000,"expected_revision":revision}))
            .unwrap();
        let project = session.project().unwrap();
        let sheet = project.sheet_target();
        let net = &project.net_labels[0];
        let port = &project.labels[0];
        let net_id = project.object_uuid(Kind::NetLabel, net.id).unwrap();
        let port_id = project.object_uuid(Kind::Port, port.id).unwrap();
        let port_point = Point { x_nm: 0, y_nm: 2_540_000 };
        assert_eq!(locate(project, net_id), Some((sheet, Point { x_nm: 1_270_000, y_nm: 0 })));
        assert_eq!(locate(project, port_id), Some((sheet, port_point)));
        let revision = session.revision();
        session.apply(net_labels::DELETE, &json!({"id":net_id.to_string(),"expected_revision":revision})).unwrap();
        let project = session.project().unwrap();
        assert_eq!(locate(project, net_id), None);
        assert_eq!(locate(project, port_id), Some((sheet, port_point)));
    }
}
