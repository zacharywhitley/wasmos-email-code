//! Component discovery registry — §14 of the Component Pipeline
//! Framework.
//!
//! Holds one [`ComponentDescriptor`] per known component and
//! answers the five queries the pipeline resolver + VelaFlow
//! palette filter need:
//!
//! - [`ComponentRegistry::consumers_of`] — every component with
//!   an operation input port matching a [`TypeTag`].
//! - [`ComponentRegistry::producers_of`] — every component with
//!   an operation output port matching a `TypeTag`.
//! - [`ComponentRegistry::converters`] — every component with an
//!   operation `from → to`, i.e. an adapter candidate.
//! - [`ComponentRegistry::implementations_of`] — every component
//!   exporting a given WIT interface.
//! - [`ComponentRegistry::executable_in`] — every component whose
//!   [`ImplementationMetadata`] requirements the current
//!   [`Environment`] satisfies.
//!
//! Companion to `cognition-adapter-registry`: the adapter
//! registry answers "which chains bridge these two types" using
//! per-adapter metadata; the component registry answers "which
//! components exist that COULD serve this port" using per-
//! component metadata.  The pipeline resolver consults both.
//!
//! [`TypeTag`]: cognition_pipeline_types::TypeTag

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod descriptor;
pub mod environment;
pub mod palette;
pub mod registry;

pub use descriptor::{
    ComponentDescriptor, ComponentMetadata, ImplementationMetadata,
    InterfaceRef, OperationDescriptor, PortDescriptor, TrustTier,
    WorldDescriptor,
};
pub use environment::Environment;
pub use palette::{filter_palette, PaletteEntry};
pub use registry::ComponentRegistry;
