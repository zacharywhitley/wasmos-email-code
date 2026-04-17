#!/usr/bin/env python3
"""Patch jco-generated JS for Safari compatibility."""
import sys
import re


def patch(path):
    with open(path) as f:
        lines = f.readlines()

    # Find public class field initializers at class level (brace_depth==1)
    # and move them into the constructor.
    in_class = False
    brace_depth = 0
    class_fields = {}  # class_name -> [(line_idx, field_text)]
    class_ctors = {}   # class_name -> line_idx of constructor

    for i, line in enumerate(lines):
        s = line.strip()
        if re.match(r'class\s+\w+', s):
            in_class = True
            class_name = re.match(r'class\s+(\w+)', s).group(1)
            brace_depth = line.count('{') - line.count('}')
            continue
        if in_class:
            brace_depth += line.count('{') - line.count('}')
            if brace_depth <= 0:
                in_class = False
                continue
            if brace_depth == 1:
                if re.match(r'^[a-zA-Z_]\w*\s*=\s*.+;$', s) and not s.startswith('#'):
                    class_fields.setdefault(class_name, []).append((i, s))
                if 'constructor(' in s and '{' in s:
                    class_ctors[class_name] = i

    # Apply patches: remove field lines, add to constructor
    remove_lines = set()
    insert_after = {}  # line_idx -> [lines to insert]

    for cls, fields in class_fields.items():
        for idx, _ in fields:
            remove_lines.add(idx)
        if cls in class_ctors:
            ctor_idx = class_ctors[cls]
            inits = [f'      this.{f}\n' for _, f in fields]
            insert_after[ctor_idx] = inits

    result = []
    for i, line in enumerate(lines):
        if i in remove_lines:
            continue
        result.append(line)
        if i in insert_after:
            result.extend(insert_after[i])

    content = ''.join(result)

    # Move Promise.withResolvers polyfill before class definitions
    pf = (
        'if (!Promise.withResolvers) {\n'
        '  Promise.withResolvers = () => {\n'
        '    let resolve;\n'
        '    let reject;\n'
        '    const promise = new Promise((res, rej) => {\n'
        '      resolve = res;\n'
        '      reject = rej;\n'
        '    });\n'
        '    return { promise, resolve, reject };\n'
        '  };\n'
        '}'
    )
    content = content.replace(pf, '')
    content = content.replace(
        'export function instantiate(getCoreModule, imports, '
        'instantiateCore = WebAssembly.instantiate) {',
        'export function instantiate(getCoreModule, imports, '
        'instantiateCore = WebAssembly.instantiate) {\n' + pf + '\n',
        1,
    )

    with open(path, 'w') as f:
        f.write(content)
    print(f'Patched {path}: moved {sum(len(v) for v in class_fields.values())} field inits')


if __name__ == '__main__':
    for p in sys.argv[1:]:
        patch(p)
