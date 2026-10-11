#!/usr/bin/env python3
"""Milestone 9 sub-task 9.1 reconnaissance.

Compiles a trivial Add ONNX model through TVM's Relax ONNX frontend + LLVM
backend, exports a native shared library, reloads it, and runs it. Prints
the artifact shape so we can compare to the "single WASM file" claim in
Part II and to whatever the nano encoder/decoder produce.
"""

import numpy as np
import onnx
import os
import tempfile
import tvm
from onnx import TensorProto, helper
from tvm import relax
from tvm.relax.frontend.onnx import from_onnx


def build_trivial_add() -> onnx.ModelProto:
    node = helper.make_node("Add", ["X", "Y"], ["Z"])
    graph = helper.make_graph(
        [node],
        "add",
        inputs=[
            helper.make_tensor_value_info("X", TensorProto.FLOAT, [2, 2]),
            helper.make_tensor_value_info("Y", TensorProto.FLOAT, [2, 2]),
        ],
        outputs=[helper.make_tensor_value_info("Z", TensorProto.FLOAT, [2, 2])],
    )
    model = helper.make_model(graph, opset_imports=[helper.make_opsetid("", 17)])
    model.ir_version = 8
    return model


def main() -> None:
    model = build_trivial_add()
    mod = from_onnx(model, keep_params_in_input=True)

    target = tvm.target.Target("llvm")
    ex = tvm.compile(mod, target)
    print(f"compiled OK: {type(ex).__name__}")

    with tempfile.TemporaryDirectory() as d:
        out = os.path.join(d, "add.so")
        ex.export_library(out)
        print(f"export_library -> {out} ({os.path.getsize(out)} bytes)")

        dev = tvm.cpu(0)
        lib = tvm.runtime.load_module(out)
        vm = relax.VirtualMachine(lib, dev)

        x = tvm.runtime.tensor(np.ones((2, 2), dtype="float32"), dev)
        y = tvm.runtime.tensor(np.ones((2, 2), dtype="float32"), dev)
        z = vm["main"](x, y)
        print(f"main([1..], [1..]) = {z.numpy().tolist()}")
        assert (z.numpy() == 2.0).all(), "unexpected result"
        print("hello-tvm OK")


if __name__ == "__main__":
    main()
