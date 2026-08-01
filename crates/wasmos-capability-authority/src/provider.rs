//! [`ProcedureProvider`] impl for [`CapabilityAuthority`].
//!
//! The impl is thin: `procedures()` clones the precomputed definition
//! vector (built once at `CapabilityAuthority::open` time) and
//! `invoke` fans out to [`crate::procedures::dispatch`].
//!
//! The trait impl deliberately lives in a dedicated module (matching
//! the `wasmos-component-manager` layout) so the module tree
//! documents *where the trait boundary is* — mutations flow through
//! [`crate::procedures`] and the store, decisions flow through
//! [`crate::authority::CapabilityAuthority::check`].

use wasmos_sql_types::procedures::{
    InvocationContext, ProcedureDefinition, ProcedureError, ProcedureProvider,
    ProcedureResult,
};
use wasmos_sql_types::Value;

use crate::authority::CapabilityAuthority;

impl ProcedureProvider for CapabilityAuthority {
    fn procedures(&self) -> Vec<ProcedureDefinition> {
        self.definitions.clone()
    }

    fn invoke(
        &self,
        procedure: &str,
        arguments: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        crate::procedures::dispatch(self, procedure, arguments, context)
    }
}
