#!/usr/bin/env python3
"""Rewrite the Inflect encoder ONNX for TVM 0.25 compatibility.

Two graph-level patches, applied in sequence:

## Pass 1 — Range limit -> Constant (Milestone 9)

M9 ONNX-graph workaround for TVM 0.25's Relax ONNX frontend bug 3
(apache/tvm#20064) — `Range._impl_v12` rejects a `relax.Call` for the
`limit` argument, which is what arrives when limit is
`ReduceMax(<runtime tensor>)`. The bug has no user-workaround at the
TVM level.

Approach: fixed-length buckets. Replace each `Range` node whose limit
is not already a `Constant` with a `Constant` node holding a static
maximum. This trades a genuinely runtime output shape for a padded
static one — correct for TTS because downstream masking already zeros
positions past actual duration, and the extra compute is bounded by
the pinned `max_frame_count`.

Heuristic: DFS the limit's producer chain. If the chain reaches a
graph input other than `tokens` (i.e. `lengths` or `length_scale`),
substitute `max_frame_count`; otherwise substitute `token_count`.
Empirically classifies the nano encoder's three Range nodes
correctly.

## Pass 2 — int64 -> int32 rewrite (Milestone 14.6b)

TVM 0.25's WebGPU codegen has no i64 support (`CodeGenWebGPU:
do not support i64` at src/backend/webgpu/codegen/codegen_webgpu.cc:344).
Nine PrimFuncs downstream of `tokens`/`lengths` — both int64 in the
untouched graph — hit this at TIR-to-WGSL lowering time. Cognition's
CPU-wasm target sidesteps the problem because LLVM's wasm32 backend
happily lowers i64. To let the same ONNX serve both targets, this
pass rewrites the graph so no int64 buffer survives to the device
codegen.

Approach: shape-pinning drives onnxsim.simplify first, so shape-of /
concat / range chains collapse into initializers. Then:

  - `tokens` -> UINT32 (unsigned skips TVM's Gather negative-index
    correction chain at frontend line 1203, which emits int64 tensors).
    Phoneme ids are always non-negative in [0, vocab_size), so uint32
    is semantically identical.
  - `lengths` -> INT32.
  - int64 initializers + int64 Constant nodes -> int32, clamped to
    ±2**20 (large enough to dominate any pinned axis at
    frame_count=1024; small enough that Legalize-generated 2*/4*
    sentinel arithmetic stays inside int32).
  - ConstantOfShape value tensors: int64 -> int32.
  - Cast(to=INT64) -> Cast(to=INT32).
  - The lone Cast(FLOAT -> INT32) is spliced out and its downstream
    Less-comparison is rewritten to compare in FLOAT space. Earlier
    revisions rerouted this Cast through INT16 to skirt TVM's frontend
    wrap-chain (which pins bits>=32 casts through an int64
    intermediate); WGSL v1 has no `i16` type either, so the intermediate
    is now eliminated at the ONNX layer by casting the *other* side of
    the Less to FLOAT (M14.6d).
  - `Equal → Where` masks get rewritten as `Sub → Abs → Sign → Sub(1,·)`
    followed by a multiplicative blend `Y + mask * (X - Y)`. TVM 0.25's
    WGSL codegen has no `i8` type (WGSL v1 booleans are stored as `i8`
    array elements in TVM's memory-plan), so any bool tensor that
    materializes as a storage buffer across a fused-kernel boundary is
    unusable on WebGPU. Recomputing the mask in pure FLOAT space
    sidesteps the storage-buffer allocation entirely (M14.6d).
  - Shape nodes are untouched — TVM's frontend converts them to
    `R.shape_of()` (compile-time symbolic), so their int64 declared
    dtype never reaches device code.
  - No-op Cast(int32 -> int32) nodes get pruned so onnxsim's
    subsequent constant-folding can collapse Pad's `pads` input to
    an initializer (TVM's Pad frontend rejects dynamic pads).

The rewritten model still runs identically on the CPU-wasm target
(same math, narrower integers).

## Usage

    python patch_encoder.py <in.onnx> <out.onnx> \\
        --token-count N --frame-count N

Idempotent modulo onnxsim's normalization — running twice with the
same params produces the same output.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

import numpy as np
import onnx
from onnx import TensorProto, helper, numpy_helper


# ---------------------------------------------------------------------------
# Pass 1 — Range limit -> Constant
# ---------------------------------------------------------------------------


def _build_producer_map(graph: onnx.GraphProto) -> dict[str, onnx.NodeProto]:
    producer: dict[str, onnx.NodeProto] = {}
    for node in graph.node:
        for out in node.output:
            producer[out] = node
    return producer


def _limit_touches_input(
    limit_value: str,
    graph: onnx.GraphProto,
    producer: dict[str, onnx.NodeProto],
    target_inputs: set[str],
) -> bool:
    """DFS from `limit_value` backward through producers; return True if
    the frontier reaches any of `target_inputs`. Cycles are impossible in
    a valid ONNX graph but we still visit-mark for safety."""
    visited: set[str] = set()
    stack = [limit_value]
    while stack:
        v = stack.pop()
        if v in visited:
            continue
        visited.add(v)
        if v in target_inputs:
            return True
        p = producer.get(v)
        if p is None:
            continue  # graph input or initializer that wasn't in target
        for inp in p.input:
            if inp and inp not in visited:
                stack.append(inp)
    return False


def _make_int64_constant(name: str, value: int) -> onnx.NodeProto:
    tensor = numpy_helper.from_array(np.array(value, dtype=np.int64), name=f"{name}_value")
    return helper.make_node(
        "Constant",
        inputs=[],
        outputs=[name],
        name=f"{name}_node",
        value=tensor,
    )


def _patch_range_limits(model: onnx.ModelProto, token_count: int, frame_count: int) -> int:
    graph = model.graph
    producer = _build_producer_map(graph)

    # Graph inputs that mark a Range as frame-axis when reached by DFS.
    # Anything derived from these depends on runtime data beyond token
    # shape. `tokens` alone is fine — token shape is pinned at compile
    # time so the resulting position range is bounded by token_count.
    frame_axis_inputs = {inp.name for inp in graph.input if inp.name in ("lengths", "length_scale")}

    ranges = [n for n in graph.node if n.op_type == "Range"]
    print(f"[patch_encoder] found {len(ranges)} Range node(s)")

    patched = 0
    for r in ranges:
        limit_input = r.input[1]
        limit_producer = producer.get(limit_input)
        if limit_producer is not None and limit_producer.op_type == "Constant":
            print(f"[patch_encoder]   {r.name}: limit already Constant, skipping")
            continue

        touches_frame = _limit_touches_input(limit_input, graph, producer, frame_axis_inputs)
        chosen = frame_count if touches_frame else token_count
        axis = "frames" if touches_frame else "tokens"
        print(f"[patch_encoder]   {r.name}: limit -> Constant({chosen}) [{axis}]")

        new_const_output = f"{r.name}_limit_const"
        const_node = _make_int64_constant(new_const_output, chosen)
        # Insert the Constant node before the Range in graph.node order so
        # topological consumers see it. ONNX doesn't strictly require order,
        # but some tools do.
        for idx, existing in enumerate(graph.node):
            if existing is r:
                graph.node.insert(idx, const_node)
                break
        r.input[1] = new_const_output
        patched += 1

    print(f"[patch_encoder] patched {patched} Range node(s)")
    return patched


# ---------------------------------------------------------------------------
# Pass 2 — int64 -> int32 rewrite (M14.6b)
# ---------------------------------------------------------------------------

# Sentinel clamp for INT64 constants that hold INT64_MIN/MAX ("to the
# end" / "from the start" markers for ONNX Slice). Large enough to
# dominate the pinned frame_count=1024 axis, small enough that
# Legalize-generated 2*/4* sentinel arithmetic stays under INT32_MAX.
_SENTINEL_HI = 1 << 20
_SENTINEL_LO = -(1 << 20)

# ONNX ops whose output dtype equals their (dominant) input dtype.
# Used by the manual dtype propagation pass that feeds the no-op Cast
# pruner — ONNX shape_inference frequently leaves dtype UNDEFINED on
# tensors whose shapes depend on symbolic dims (token_count,
# frame_count).
_DTYPE_PRESERVING_OPS = frozenset({
    "Reshape", "Transpose", "Slice", "Squeeze", "Unsqueeze",
    "Identity", "Concat", "Tile", "Pad", "Expand", "Neg", "Abs", "Sign",
    "ReduceMin", "ReduceMax", "ReduceSum", "ReduceProd", "ReduceMean",
    "Add", "Sub", "Mul", "Div", "Mod", "Min", "Max", "Where",
    "Gather", "GatherElements", "GatherND", "ScatterND",
    "Flatten", "Split",
})


def _clip_i64_to_i32(arr: np.ndarray) -> np.ndarray:
    return np.clip(arr, _SENTINEL_LO, _SENTINEL_HI).astype(np.int32)


def _compute_dtype_map(g: onnx.GraphProto) -> dict[str, int]:
    """Best-effort tensor-name → TensorProto dtype map.

    Combines graph inputs, initializers, value_info entries whose dtype
    is set, Constant node outputs, and forward-propagates through
    dtype-preserving ops (see `_DTYPE_PRESERVING_OPS`). Also sets Cast
    outputs to their `to` attribute and Shape outputs to INT64 (TVM's
    ONNX frontend contract). Used by the 4b splice and 4d comparison
    fixup to know the *current* dtype of each intermediate after the
    int64→int32 rewrite has already flipped inputs / initializers /
    Constants.
    """
    dt: dict[str, int] = {}
    for i in g.input:
        dt[i.name] = i.type.tensor_type.elem_type
    for init in g.initializer:
        dt[init.name] = init.data_type
    for vi in g.value_info:
        d = vi.type.tensor_type.elem_type
        if d != TensorProto.UNDEFINED:
            dt[vi.name] = d
    for n in g.node:
        if n.op_type == "Constant":
            for attr in n.attribute:
                if attr.name == "value":
                    dt[n.output[0]] = attr.t.data_type
        elif n.op_type == "Cast":
            to_attr = next((a for a in n.attribute if a.name == "to"), None)
            if to_attr is not None:
                dt[n.output[0]] = to_attr.i
        elif n.op_type == "Shape":
            dt[n.output[0]] = TensorProto.INT64
        elif n.op_type == "ConstantOfShape":
            for attr in n.attribute:
                if attr.name == "value":
                    dt[n.output[0]] = attr.t.data_type
    # Forward-propagate through dtype-preserving ops.
    for _ in range(20):
        changed = False
        for n in g.node:
            if n.op_type not in _DTYPE_PRESERVING_OPS:
                continue
            for inp in n.input:
                if inp in dt:
                    for out in n.output:
                        if out not in dt:
                            dt[out] = dt[inp]
                            changed = True
                    break
        if not changed:
            break
    return dt


def _topo_sort(g: onnx.GraphProto) -> None:
    """Re-order `g.node` so producers precede consumers.

    ONNX runtimes generally assume topological order; onnxsim and TVM's
    Relax frontend rely on it. After we splice in new Sub/Abs/Sign/Mul/
    Add / Cast nodes for the 4c and 4d rewrites, appending them to the
    end of the node list can leave the graph out of topological order
    if any producer of a new node lives after some consumer of it.
    Kahn's algorithm; stable — nodes that were already in valid order
    stay in original relative position.
    """
    producer_index: dict[str, int] = {}
    for idx, n in enumerate(g.node):
        for out in n.output:
            producer_index[out] = idx

    graph_side_names: set[str] = set()
    graph_side_names.update(i.name for i in g.input)
    graph_side_names.update(t.name for t in g.initializer)

    n_nodes = len(g.node)
    indeg = [0] * n_nodes
    edges: list[list[int]] = [[] for _ in range(n_nodes)]
    for idx, n in enumerate(g.node):
        for inp in n.input:
            if not inp or inp in graph_side_names:
                continue
            src = producer_index.get(inp)
            if src is None or src == idx:
                continue
            edges[src].append(idx)
            indeg[idx] += 1

    # Stable-ordered ready queue (preserves original relative order).
    order: list[int] = []
    ready = [i for i in range(n_nodes) if indeg[i] == 0]
    while ready:
        # Preserve original insertion order among ready nodes.
        i = ready.pop(0)
        order.append(i)
        for j in edges[i]:
            indeg[j] -= 1
            if indeg[j] == 0:
                # Insert j at correct position to preserve original order.
                inserted = False
                for k, r in enumerate(ready):
                    if r > j:
                        ready.insert(k, j)
                        inserted = True
                        break
                if not inserted:
                    ready.append(j)

    if len(order) != n_nodes:
        # Cycle or missing producer — leave node order untouched.
        print(
            f"[patch_encoder]   topo_sort WARNING: {len(order)}/{n_nodes} "
            "nodes scheduled; graph may have a cycle"
        )
        return

    new_nodes = [g.node[i] for i in order]
    del g.node[:]
    g.node.extend(new_nodes)


def _rewrite_int64_to_int32(model: onnx.ModelProto) -> None:
    """See module docstring pass 2 for the strategy."""
    g = model.graph

    # 1. Input dtypes.
    for i in g.input:
        if i.name == "tokens" and i.type.tensor_type.elem_type == TensorProto.INT64:
            i.type.tensor_type.elem_type = TensorProto.UINT32
            print("[patch_encoder]   input tokens: INT64 -> UINT32")
        elif i.name == "lengths" and i.type.tensor_type.elem_type == TensorProto.INT64:
            i.type.tensor_type.elem_type = TensorProto.INT32
            print("[patch_encoder]   input lengths: INT64 -> INT32")

    # 2a. Initializers.
    n_init_flipped = 0
    for init in g.initializer:
        if init.data_type != TensorProto.INT64:
            continue
        arr = numpy_helper.to_array(init)
        new_tensor = numpy_helper.from_array(_clip_i64_to_i32(arr), name=init.name)
        init.CopyFrom(new_tensor)
        n_init_flipped += 1
    print(f"[patch_encoder]   flipped {n_init_flipped} initializers int64 -> int32")

    # 2b. Constant nodes.
    n_const_flipped = 0
    for n in g.node:
        if n.op_type != "Constant":
            continue
        for attr in n.attribute:
            if attr.name == "value" and attr.t.data_type == TensorProto.INT64:
                arr = numpy_helper.to_array(attr.t)
                new_tensor = numpy_helper.from_array(_clip_i64_to_i32(arr), name=attr.t.name)
                attr.t.CopyFrom(new_tensor)
                n_const_flipped += 1
    print(f"[patch_encoder]   flipped {n_const_flipped} Constant int64 -> int32")

    # 3. ConstantOfShape value tensors.
    n_cos_flipped = 0
    for n in g.node:
        if n.op_type != "ConstantOfShape":
            continue
        for attr in n.attribute:
            if attr.name == "value" and attr.t.data_type == TensorProto.INT64:
                arr = numpy_helper.to_array(attr.t)
                new_tensor = numpy_helper.from_array(arr.astype(np.int32), name=attr.t.name)
                attr.t.CopyFrom(new_tensor)
                n_cos_flipped += 1
    print(f"[patch_encoder]   flipped {n_cos_flipped} ConstantOfShape value tensors int64 -> int32")

    # 4. Cast(to=INT64) -> Cast(to=INT32).
    n_cast_flipped = 0
    for n in g.node:
        if n.op_type != "Cast":
            continue
        for attr in n.attribute:
            if attr.name == "to" and attr.i == TensorProto.INT64:
                attr.i = TensorProto.INT32
                n_cast_flipped += 1
    print(f"[patch_encoder]   flipped {n_cast_flipped} Cast(to=INT64) -> Cast(to=INT32)")

    # 4b. Splice out Cast(FLOAT -> INT32); rewrite downstream Less to
    # compare in FLOAT space (M14.6d). Earlier attempts rerouted the
    # cast through INT16 to skirt the wrap-chain int64 emission — WGSL
    # v1 has no `i16` type either, so we now eliminate the float→int
    # conversion at the ONNX layer by pushing FLOAT downstream and
    # casting the *other* Less operand to FLOAT.
    dt_pre = _compute_dtype_map(g)
    float_to_int32_casts = []
    for n in g.node:
        if n.op_type != "Cast":
            continue
        to_attr = next((a for a in n.attribute if a.name == "to"), None)
        if to_attr is None or to_attr.i != TensorProto.INT32:
            continue
        if dt_pre.get(n.input[0]) == TensorProto.FLOAT:
            float_to_int32_casts.append(n)

    for cast in float_to_int32_casts:
        cast_in = cast.input[0]
        cast_out = cast.output[0]
        # Rewire every consumer of cast_out to consume cast_in directly.
        for other in g.node:
            for i, inp in enumerate(other.input):
                if inp == cast_out:
                    other.input[i] = cast_in
        for o in g.output:
            if o.name == cast_out:
                o.name = cast_in
        # Drop stale value_info for cast_out to avoid double-declared dtype.
        keep_vi = [v for v in g.value_info if v.name != cast_out]
        del g.value_info[:]
        g.value_info.extend(keep_vi)
    if float_to_int32_casts:
        for c in float_to_int32_casts:
            g.node.remove(c)
        print(
            f"[patch_encoder]   spliced out {len(float_to_int32_casts)} "
            "Cast(FLOAT->INT32); downstream compare will be in FLOAT space"
        )

    # 4c. Rewrite `Equal → Where(bool, X, Y)` to a pure-FLOAT
    # multiplicative blend so no bool tensor materializes as a WGSL
    # storage buffer (M14.6d). WGSL v1 has no `i8` type, but TVM's
    # memory planner stores bool tensors as `array<i8>` in the emitted
    # shader source. Fix by recomputing the mask in FLOAT space via
    # `mask_f32 = 1 - Sign(Abs(A - B))` (yields 1.0 when A==B, 0.0
    # otherwise for finite A, B), then blending:
    #   Where(cond, X, Y) == Y + mask_f32 * (X - Y)
    # The rewrite preserves broadcasting shape because Sub/Abs/Sign/Mul
    # all use the same ONNX broadcasting rules as Equal + Where.
    consumers_map: dict[str, list[onnx.NodeProto]] = {}
    for n in g.node:
        for inp in n.input:
            consumers_map.setdefault(inp, []).append(n)

    equal_nodes = [n for n in g.node if n.op_type == "Equal"]
    n_equals_rewritten = 0
    for eq in equal_nodes:
        eq_out = eq.output[0]
        where_consumers = [
            c for c in consumers_map.get(eq_out, [])
            if c.op_type == "Where" and c.input[0] == eq_out
        ]
        if not where_consumers:
            continue

        # Only rewrite Equal → Where when Equal has exactly two float inputs
        # (a scalar/tensor pair) — otherwise the Sign-based mask would be
        # semantically different (e.g., bool inputs).
        a, b = eq.input[0], eq.input[1]
        a_dt = dt_pre.get(a)
        b_dt = dt_pre.get(b)
        if a_dt != TensorProto.FLOAT or b_dt != TensorProto.FLOAT:
            print(
                f"[patch_encoder]   Equal {eq.name}: inputs not both FLOAT "
                f"(a={a_dt}, b={b_dt}); skipping mask rewrite"
            )
            continue

        base = (eq.name or "equal").replace("/", "_").lstrip("_") or "equal"
        sub_out = f"{eq_out}__ew_sub"
        abs_out = f"{eq_out}__ew_abs"
        sign_out = f"{eq_out}__ew_sign"
        one_const_name = f"{eq_out}__ew_one"
        mask_out = f"{eq_out}__ew_mask_f32"

        one_tensor = numpy_helper.from_array(
            np.array(1.0, dtype=np.float32), name=one_const_name
        )
        new_nodes: list[onnx.NodeProto] = [
            helper.make_node(
                "Constant", [], [one_const_name],
                name=f"{base}__const_1_node", value=one_tensor,
            ),
            helper.make_node("Sub", [a, b], [sub_out], name=f"{base}__sub_node"),
            helper.make_node("Abs", [sub_out], [abs_out], name=f"{base}__abs_node"),
            helper.make_node("Sign", [abs_out], [sign_out], name=f"{base}__sign_node"),
            helper.make_node(
                "Sub", [one_const_name, sign_out], [mask_out],
                name=f"{base}__mask_node",
            ),
        ]

        for w in where_consumers:
            _cond, x, y = w.input[0], w.input[1], w.input[2]
            wbase = (w.name or "where").replace("/", "_").lstrip("_") or "where"
            diff_out = f"{w.output[0]}__ew_diff"
            scaled_out = f"{w.output[0]}__ew_scaled"
            final_out = w.output[0]  # preserve consumer wiring
            new_nodes.extend([
                helper.make_node("Sub", [x, y], [diff_out], name=f"{wbase}__diff_node"),
                helper.make_node(
                    "Mul", [mask_out, diff_out], [scaled_out],
                    name=f"{wbase}__mul_node",
                ),
                helper.make_node(
                    "Add", [scaled_out, y], [final_out],
                    name=f"{wbase}__add_node",
                ),
            ])

        # Remove Equal + Where nodes we just replaced.
        for r in [eq] + where_consumers:
            g.node.remove(r)
        # Drop stale value_info for tensors we removed / replaced.
        stale = {eq_out} | {w.output[0] for w in where_consumers}
        keep_vi = [v for v in g.value_info if v.name not in stale]
        del g.value_info[:]
        g.value_info.extend(keep_vi)
        g.node.extend(new_nodes)
        n_equals_rewritten += 1

    if n_equals_rewritten:
        print(
            f"[patch_encoder]   rewrote {n_equals_rewritten} Equal→Where chain(s) "
            "to multiplicative FLOAT blend"
        )
        # Re-topo-sort the graph so downstream shape_inference sees a
        # well-ordered node list. See _topo_sort docstring.
        _topo_sort(g)

    # 4d. After splice-out (4b), Less/Greater/Equal comparisons may now
    # have mismatched INT32-vs-FLOAT input dtypes. Cast the INT-side
    # operand to FLOAT so the comparison is well-typed.
    dt_post = _compute_dtype_map(g)
    _MISMATCH_COMPARE_OPS = frozenset({
        "Less", "Greater", "LessOrEqual", "GreaterOrEqual",
    })
    n_mismatch_fixed = 0
    for n in g.node:
        if n.op_type not in _MISMATCH_COMPARE_OPS:
            continue
        if len(n.input) < 2:
            continue
        d0 = dt_post.get(n.input[0])
        d1 = dt_post.get(n.input[1])
        if d0 == d1 or d0 is None or d1 is None:
            continue
        int_side = None
        if d0 == TensorProto.FLOAT and d1 in (TensorProto.INT32, TensorProto.INT64):
            int_side = 1
        elif d1 == TensorProto.FLOAT and d0 in (TensorProto.INT32, TensorProto.INT64):
            int_side = 0
        if int_side is None:
            continue
        int_inp = n.input[int_side]
        cast_out = f"{int_inp}__as_float"
        cast_node = helper.make_node(
            "Cast", [int_inp], [cast_out],
            name=f"{n.name or 'Less'}__cast_input_{int_side}_to_float",
            to=TensorProto.FLOAT,
        )
        g.node.append(cast_node)
        n.input[int_side] = cast_out
        dt_post[cast_out] = TensorProto.FLOAT
        n_mismatch_fixed += 1
    if n_mismatch_fixed:
        print(
            f"[patch_encoder]   patched {n_mismatch_fixed} mismatched-dtype "
            "comparison(s) with Cast(INT->FLOAT)"
        )
        _topo_sort(g)

    # 5. Drop stale value_info; run shape_inference.
    del g.value_info[:]
    try:
        inferred = onnx.shape_inference.infer_shapes(model, strict_mode=False)
        model.graph.CopyFrom(inferred.graph)
    except Exception as e:  # pragma: no cover
        print(f"[patch_encoder]   shape_inference WARNING: {e}")

    # 6. Manual dtype propagation for dtype-preserving ops.
    g = model.graph
    dtype: dict[str, int] = {}
    for i in g.input:
        dtype[i.name] = i.type.tensor_type.elem_type
    for init in g.initializer:
        dtype[init.name] = init.data_type
    for vi in g.value_info:
        dt = vi.type.tensor_type.elem_type
        if dt != TensorProto.UNDEFINED:
            dtype[vi.name] = dt
    for n in g.node:
        if n.op_type == "Constant":
            for attr in n.attribute:
                if attr.name == "value":
                    dtype[n.output[0]] = attr.t.data_type

    for _ in range(20):
        changed = False
        for n in g.node:
            if n.op_type not in _DTYPE_PRESERVING_OPS:
                continue
            for inp in n.input:
                if inp in dtype:
                    for out in n.output:
                        if out not in dtype:
                            dtype[out] = dtype[inp]
                            changed = True
                    break
        if not changed:
            break

    for n in g.node:
        if n.op_type == "Cast":
            to_attr = next((a for a in n.attribute if a.name == "to"), None)
            if to_attr:
                dtype[n.output[0]] = to_attr.i
        elif n.op_type == "Shape":
            dtype[n.output[0]] = TensorProto.INT64
        elif n.op_type == "ConstantOfShape":
            for attr in n.attribute:
                if attr.name == "value":
                    dtype[n.output[0]] = attr.t.data_type

    # 7. Prune no-op Cast(int32 -> int32) nodes so onnxsim can fold
    # downstream Pad `pads` inputs to an initializer at compile time.
    noop_casts = []
    for n in g.node:
        if n.op_type != "Cast":
            continue
        to_attr = next((a for a in n.attribute if a.name == "to"), None)
        if to_attr is None:
            continue
        inp_dt = dtype.get(n.input[0])
        if inp_dt is not None and inp_dt == to_attr.i:
            noop_casts.append(n)

    if noop_casts:
        rename = {c.output[0]: c.input[0] for c in noop_casts}
        for n in g.node:
            for i, inp in enumerate(n.input):
                if inp in rename:
                    n.input[i] = rename[inp]
        for o in g.output:
            if o.name in rename:
                o.name = rename[o.name]
        keep = [n for n in g.node if n not in noop_casts]
        del g.node[:]
        g.node.extend(keep)
        keep_vi = [v for v in g.value_info if v.name not in rename]
        del g.value_info[:]
        g.value_info.extend(keep_vi)
        print(f"[patch_encoder]   pruned {len(noop_casts)} no-op Cast(int32->int32) nodes")
        try:
            inferred = onnx.shape_inference.infer_shapes(model, strict_mode=False)
            model.graph.CopyFrom(inferred.graph)
        except Exception as e:  # pragma: no cover
            print(f"[patch_encoder]   shape_inference (post-prune) WARNING: {e}")


# ---------------------------------------------------------------------------
# Top-level driver
# ---------------------------------------------------------------------------


def patch(in_path: Path, out_path: Path, token_count: int, frame_count: int) -> int:
    model = onnx.load(str(in_path))

    # Pass 1 — Range limit -> Constant.
    n_ranges_patched = _patch_range_limits(model, token_count, frame_count)

    if n_ranges_patched:
        try:
            model = onnx.shape_inference.infer_shapes(model)
        except Exception as e:  # pragma: no cover
            print(f"[patch_encoder] shape inference warning (non-fatal): {e}")

    # Simplify with pinned shapes so `Shape` -> `Constant` folding
    # completes before pass 2 walks the graph. Without this, Shape ops
    # emit int64 tensors that flow into downstream Concat/Reshape chains
    # our int32 rewrite cannot then fold — TVM's ONNX Pad frontend
    # rejects the resulting non-Constant `pads` input.
    print("[patch_encoder] onnxsim with pinned shapes for int32 rewrite")
    import onnxsim
    pins = {"tokens": [1, token_count], "lengths": [1], "length_scale": []}
    model, ok = onnxsim.simplify(model, overwrite_input_shapes=pins)
    if not ok:  # pragma: no cover
        print("[patch_encoder] onnxsim check failed", file=sys.stderr)
        return 3
    print(f"[patch_encoder]   simplified nodes: {len(model.graph.node)}")

    # Pass 2 — int64 -> int32.
    print("[patch_encoder] int64 -> int32 rewrite")
    _rewrite_int64_to_int32(model)

    # Validate.
    try:
        onnx.checker.check_model(model, full_check=False)
        print("[patch_encoder] onnx.checker.check_model OK")
    except onnx.checker.ValidationError as e:
        print(f"[patch_encoder] onnx.checker.ValidationError: {e}", file=sys.stderr)
        return 4

    onnx.save(model, str(out_path))
    print(f"[patch_encoder] wrote {out_path}")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("in_path", type=Path)
    ap.add_argument("out_path", type=Path)
    ap.add_argument("--token-count", type=int, default=64)
    ap.add_argument("--frame-count", type=int, default=200)
    args = ap.parse_args()
    return patch(args.in_path, args.out_path, args.token_count, args.frame_count)


if __name__ == "__main__":
    sys.exit(main())
