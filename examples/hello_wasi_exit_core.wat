(module
    (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
    (func (export "run")
        i32.const 42
        call $exit
        unreachable)
    (memory (export "memory") 1)
)
