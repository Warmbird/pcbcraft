//! Compare catalog constraints without replacing the board's adoption or copying geometry.
use super::{BoardView, CommandError, Serialize, Uuid, Value, json};
use std::collections::BTreeSet;

/// The candidate used for this report's rule differences and geometry findings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProfilePreview {
    pub profile: Uuid,
    pub pinned_revision: u32,
    pub candidate_revision: u32,
    /// Changed constraints in field order. Arrays such as permitted via spans are one limit.
    pub changes: Vec<String>,
}

impl BoardView<'_> {
    /// Only the active catalog head can replace an older pin of the same profile.
    pub fn newer_profile_revision(self) -> Option<u32> {
        let pin = self.fabrication_profile()?;
        let head = self.project().fabrication_profiles().head(pin.profile)?;
        (!head.removed && head.revision > pin.revision).then_some(head.revision)
    }

    pub(super) fn preview_profile(&mut self, value: &Value) -> Result<(), CommandError> {
        let revision = value.as_u64().and_then(|n| u32::try_from(n).ok());
        if revision.is_none() || revision != self.newer_profile_revision() {
            return Err(CommandError::InvalidParams("Expected the newer active catalog revision of the board's pinned fabrication profile.".into()));
        }
        self.preview_revision = revision;
        Ok(())
    }

    pub(super) fn profile_preview(self) -> Option<ProfilePreview> {
        let candidate_revision = self.preview_revision?;
        let pin = self.fabrication_profile()?;
        let old = self.project().fabrication_profiles().get(pin.profile, pin.revision)?;
        let candidate = self.pinned_fabrication_profile()?;
        let mut changes = Vec::new();
        compare("constraints", &json!(old.constraints), &json!(candidate.constraints), &mut changes);
        Some(ProfilePreview { profile: pin.profile, pinned_revision: pin.revision, candidate_revision, changes })
    }
}

fn compare(path: &str, old: &Value, new: &Value, changes: &mut Vec<String>) {
    if old == new {
        return;
    }
    if old.is_object() || new.is_object() {
        let keys = [old, new].into_iter().filter_map(Value::as_object).flat_map(|map| map.keys()).collect::<BTreeSet<_>>();
        for key in keys {
            compare(&format!("{path}.{key}"), &old[key], &new[key], changes);
        }
    } else {
        let display = |v: &Value| if v.is_null() { "unset".to_owned() } else { v.to_string() };
        changes.push(format!("{path}: {} → {}", display(old), display(new)));
    }
}
