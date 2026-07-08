;; A component whose `run` enters a tight infinite loop.
;; Meant to hit `--fuel N` and trap out-of-fuel deterministically.
(component
    (core module $m
        (func (export "spin")
            (loop $l (br $l)))
    )
    (core instance $mi (instantiate $m))
    (func (export "run")
        (canon lift (core func $mi "spin")))
)
