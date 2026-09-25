// Typed bindings for the hardware-tpm world. Host imports the `device`
// interface; the guest exports lifecycle/commands/tis.
wasmtime::component::bindgen!({
    path: "../tpm-wit/wit",
    world: "hardware-tpm",
});
