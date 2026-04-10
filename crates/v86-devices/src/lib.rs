//! Device models for the v86 wasip2 component.
//!
//! This crate is where the JS-shaped device emulation from upstream v86
//! (PIT, RTC, 16550 UART, IDE, PIC shadow, etc.) gets re-implemented in
//! Rust. The first pass is just a port-I/O *observer* — every port access
//! from the guest is recorded so we can see what the BIOS actually touches,
//! which then tells us which devices to implement next.
//!
//! The host-shim's `io_port_read*` / `io_port_write*` stubs delegate here.

pub mod io;
