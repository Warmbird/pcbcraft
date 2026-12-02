//! Authored board impedance targets; declarations are not solver results.

mod check;
mod profiles;
pub use check::worker;
pub use check::{CHECK_WIDTHS, Finding, FindingKind, WidthCheckJob};
pub(crate) use check::{bindings_schema, parse_bindings};
pub use profiles::{Dimensions, Layer, MAX_DIMENSION_NM, MAX_LAYERS, MAX_PROFILES, Mode, PreparedProfiles, Profile, ProfileJob, SET, Target};
pub(crate) use profiles::{canonicalize, schema, validate};
