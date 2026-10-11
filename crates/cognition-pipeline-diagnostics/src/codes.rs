//! Stable diagnostic codes.  Every renderer surfaces the code so
//! users can look it up in documentation without matching prose.

/// The edge's producer and consumer types don't match and no
/// adapter chain bridges them.  Corresponds to the spec §32
/// worked example.
pub const E_EDGE_INCOMPATIBLE: &str = "E1032";

/// The edge's types don't match but one or more adapter chains
/// exist.  Emitted as a note (not an error) so the user can
/// review and accept a chain (§12 no-silent-scaffolding).
pub const E_EDGE_ADAPTABLE: &str = "N1033";
