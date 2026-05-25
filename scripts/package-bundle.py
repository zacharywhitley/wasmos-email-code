#!/usr/bin/env python3
"""
Build WasmMachine Application Component Bundle manifests from artifacts.

Usage:
    scripts/package-bundle.py coreutils ~/git/coreutils-wasm/build
    scripts/package-bundle.py claude-code agent-component/agent.component.wasm
"""

import hashlib
import json
import os
import sys

def sha256_file(path):
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for chunk in iter(lambda: f.read(65536), b''):
            h.update(chunk)
    return f"sha256:{h.hexdigest()}"

def uv_commands():
    """The `commands` capability for the uv variants, honoring UV_WASM_PYTHON /
    UV_WASM_GIT so the grants match the command names uv invokes at runtime."""
    py = os.environ.get("UV_WASM_PYTHON", "python")
    git = os.environ.get("UV_WASM_GIT", "git")
    return [
        {"command": py, "allowed_args": []},
        {"command": git, "allowed_args": []},
    ]

def build_coreutils_bundle(build_dir):
    """Build a component package bundle for coreutils."""
    components = []
    entrypoints = []

    for f in sorted(os.listdir(build_dir)):
        if not f.endswith('-component.wasm'):
            continue
        name = f.replace('-component.wasm', '')
        path = os.path.join(build_dir, f)
        size = os.path.getsize(path)
        digest = sha256_file(path)

        components.append({
            "name": name,
            "artifact": {
                "digest": digest,
                "size": size,
                "media_type": "application/wasm",
                "sources": [{"kind": "file", "uri": path}],
            },
            "wit_world": "wasi:cli/command@0.2.0",
        })
        entrypoints.append({
            "name": name,
            "component": name,
            "path": f"/bin/{name}",
            "args": [],
        })

    bundle = {
        "name": "coreutils",
        "version": "0.1.0",
        "kind": "component",
        "description": f"GNU coreutils as WASM components ({len(components)} tools)",
        "components": components,
        "entrypoints": entrypoints,
        "requires": [
            "wasi:cli/command@0.2.0",
            "wasi:filesystem/types@0.2.0",
        ],
        "provides": [],
        "filesystem": [],
        "default_capabilities": {
            "filesystem": [{"path": "/**", "mode": "read"}],
            "commands": [],
            "network": [],
            "repository": [],
            "model": [],
            "deny": [],
        },
        "dependencies": [],
        "identity": None,
    }
    return bundle

def build_single_component_bundle(name, wasm_path, **kwargs):
    """Build an application bundle from a single WASM component."""
    size = os.path.getsize(wasm_path)
    digest = sha256_file(wasm_path)

    bundle = {
        "name": name,
        "version": kwargs.get("version", "0.1.0"),
        "kind": "application",
        "description": kwargs.get("description", f"{name} WasmMachine application"),
        "components": [{
            "name": name,
            "artifact": {
                "digest": digest,
                "size": size,
                "media_type": "application/wasm",
                "sources": [{"kind": "file", "uri": os.path.abspath(wasm_path)}],
            },
            "wit_world": kwargs.get("wit_world", "wasi:cli/command@0.2.0"),
        }],
        "entrypoints": [{
            "name": kwargs.get("entrypoint", name),
            "component": name,
            "path": f"/bin/{kwargs.get('entrypoint', name)}",
            "args": [],
        }],
        "requires": kwargs.get("requires", ["wasi:cli/command@0.2.0"]),
        "provides": [],
        "filesystem": [],
        "default_capabilities": kwargs.get("capabilities", None),
        "dependencies": kwargs.get("dependencies", []),
        "identity": None,
    }
    return bundle


def main():
    if len(sys.argv) < 3:
        print("Usage: scripts/package-bundle.py <name> <path>", file=sys.stderr)
        print("  coreutils <build-dir>   — package all coreutils", file=sys.stderr)
        print("  claude-code <wasm-path> — package Claude Code agent", file=sys.stderr)
        print("  <name> <wasm-path>      — package any single component", file=sys.stderr)
        sys.exit(1)

    name = sys.argv[1]
    path = os.path.expanduser(sys.argv[2])
    out_dir = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "packages")
    os.makedirs(out_dir, exist_ok=True)

    if name == "coreutils":
        bundle = build_coreutils_bundle(path)
    elif name == "claude-code":
        bundle = build_single_component_bundle(
            "claude-code", path,
            description="Claude Code AI agent — filesystem, git, command execution, HTTP, terminal",
            entrypoint="claude",
            wit_world="wasmmachine:agent/agent",
            requires=[
                "wasi:cli/command@0.2.0",
                "wasi:filesystem/types@0.2.0",
                "wasi:sockets/tcp@0.2.0",
                "wasi:http/outgoing-handler@0.2.0",
                "wasmmachine:terminal",
                "wasmmachine:ai/model-broker",
            ],
            capabilities={
                "filesystem": [{"path": "/workspace/**", "mode": "read-write"}],
                "commands": [{"command": "*", "allowed_args": []}],
                "network": [
                    {"domain": "api.anthropic.com", "ports": [443]},
                    {"domain": "*.githubusercontent.com", "ports": [443]},
                ],
                "repository": [{"repo": "*", "operations": ["status", "diff", "commit", "push", "pr"]}],
                "model": [{"provider": "anthropic", "models": ["claude-sonnet-4-20250514", "claude-opus-4-20250514"]}],
                "deny": [],
            },
        )
    elif name == "uv":
        bundle = build_single_component_bundle(
            "uv", path,
            description="uv — Python package manager (wasm32-wasip2); shells out to python/git via the command service",
            entrypoint="uv",
            requires=[
                "wasi:cli/command@0.2.0",
                "wasi:filesystem/types@0.2.0",
                "wasi:filesystem/preopens@0.2.0",
                "wasi:io/streams@0.2.0",
                "wasi:clocks/wall-clock@0.2.0",
                "wasi:clocks/monotonic-clock@0.2.0",
                "wasi:random/random@0.2.0",
                "wasmmachine:command/exec@0.1.0",
            ],
            capabilities={
                "filesystem": [{"path": "/workspace/**", "mode": "read-write"}],
                "commands": uv_commands(),
                "network": [],
                "repository": [],
                "model": [],
                "deny": [],
            },
            dependencies=[
                {"name": "python", "version": ">=3.12.0", "kind": "application"},
            ],
        )
    elif name == "uv-ipc":
        bundle = build_single_component_bundle(
            "uv-ipc", path,
            description="uv (wasm32-wasip2), IPC backend — shells out to python/git via the /run/wasm/ipc command mailbox",
            entrypoint="uv",
            requires=[
                "wasi:cli/command@0.2.0",
                "wasi:filesystem/types@0.2.0",
                "wasi:filesystem/preopens@0.2.0",
                "wasi:io/streams@0.2.0",
                "wasi:clocks/wall-clock@0.2.0",
                "wasi:clocks/monotonic-clock@0.2.0",
                "wasi:random/random@0.2.0",
            ],
            capabilities={
                "filesystem": [
                    {"path": "/workspace/**", "mode": "read-write"},
                    {"path": "/run/wasm/ipc/**", "mode": "read-write"},
                ],
                "commands": uv_commands(),
                "network": [],
                "repository": [],
                "model": [],
                "deny": [],
            },
            dependencies=[
                {"name": "python", "version": ">=3.12.0", "kind": "application"},
            ],
        )
    elif name == "uv-wit":
        bundle = build_single_component_bundle(
            "uv-wit", path,
            description="uv (wasm32-wasip2), WIT-exec core composed with the command-provider; shells out to python/git via the /run/wasm/ipc command mailbox",
            entrypoint="uv",
            requires=[
                "wasi:cli/command@0.2.0",
                "wasi:filesystem/types@0.2.0",
                "wasi:filesystem/preopens@0.2.0",
                "wasi:io/streams@0.2.0",
                "wasi:clocks/wall-clock@0.2.0",
                "wasi:clocks/monotonic-clock@0.2.0",
                "wasi:random/random@0.2.0",
            ],
            capabilities={
                "filesystem": [
                    {"path": "/workspace/**", "mode": "read-write"},
                    {"path": "/run/wasm/ipc/**", "mode": "read-write"},
                ],
                "commands": uv_commands(),
                "network": [],
                "repository": [],
                "model": [],
                "deny": [],
            },
            dependencies=[
                {"name": "python", "version": ">=3.12.0", "kind": "application"},
            ],
        )
    else:
        bundle = build_single_component_bundle(name, path)

    out_path = os.path.join(out_dir, f"{name}.json")
    with open(out_path, 'w') as f:
        json.dump(bundle, f, indent=2)

    # Summary
    n_components = len(bundle["components"])
    total_size = sum(c["artifact"]["size"] for c in bundle["components"])
    n_entrypoints = len(bundle["entrypoints"])
    print(f"Package: {bundle['name']} v{bundle['version']} ({bundle['kind']})")
    print(f"  components:  {n_components}")
    print(f"  entrypoints: {n_entrypoints}")
    print(f"  total size:  {total_size / 1024 / 1024:.1f} MiB")
    print(f"  requires:    {len(bundle['requires'])} interfaces")
    print(f"  manifest:    {out_path}")


if __name__ == "__main__":
    main()
