// Parser tests — parity with `crates/wasmos-viz-ir/src/parser.rs`'s
// test coverage. Every case here has a mirror on the Rust side.

import { describe, expect, it } from "vitest";
import { parse, VizIrParseError } from "./parser.js";

const HEADLINE = `
visualization "requests" {
    source dataset {
        query: "SELECT bucket, service, latency FROM t"
        columns: [bucket: temporal, service: string, latency: number]
    }
    marks {
        bar {
            x: bucket
            y: latency
            fill: chart-categorical(service)
        }
    }
    interactions {
        hover: highlight-mark
        click: emit-selection
    }
    style {
        padding: 24
        axes { chart-axis-line, chart-grid }
    }
}
`;

describe("parser — happy paths", () => {
    it("parses the headline example", () => {
        const viz = parse(HEADLINE);
        expect(viz.name).toBe("requests");
        expect(viz.sources).toHaveLength(1);
        expect(viz.sources[0].columns).toHaveLength(3);
        expect(viz.marks).not.toBeNull();
        expect(viz.marks![0].markType).toBe("bar");
        expect(viz.marks![0].bindings).toHaveLength(3);
        expect(viz.interactions![0].event).toBe("hover");
        expect(viz.interactions![1].action).toBe("emit-selection");
        expect(viz.style!.padding).toBe(24);
        expect(viz.style!.axisRoles).toEqual(["chart-axis-line", "chart-grid"]);
    });

    it("parses a minimal visualization", () => {
        const viz = parse(`
visualization "m" {
    source d { query: "SELECT x FROM t" columns: [x: number] }
    marks { point { x: x } }
}
`);
        expect(viz.name).toBe("m");
        expect(viz.interactions).toBeNull();
        expect(viz.style).toBeNull();
    });

    it("parses every mark type", () => {
        for (const mt of ["bar", "line", "scatter", "area", "point", "arc"]) {
            const viz = parse(`
visualization "m" {
    source d { query: "SELECT a, b FROM t" columns: [a: number, b: number] }
    marks { ${mt} { x: a, y: b } }
}
`);
            expect(viz.marks![0].markType).toBe(mt);
        }
    });

    it("parses every column type", () => {
        const viz = parse(`
visualization "c" {
    source d { query: "s" columns: [a: string, b: number, c: boolean, d: temporal] }
    marks { point { x: a } }
}
`);
        const t = viz.sources[0].columns.map((c) => c.columnType);
        expect(t).toEqual(["string", "number", "boolean", "temporal"]);
    });

    it("parses a role-fn value", () => {
        const viz = parse(`
visualization "r" {
    source d { query: "s" columns: [a: number, s: string] }
    marks { bar { x: a, fill: chart-categorical(s) } }
}
`);
        const bind = viz.marks![0].bindings[1];
        expect(bind.value.kind).toBe("role");
        if (bind.value.kind === "role") {
            expect(bind.value.name).toBe("chart-categorical");
            expect(bind.value.argColumn).toBe("s");
        }
    });

    it("parses column reference without a role fn", () => {
        const viz = parse(`
visualization "c" {
    source d { query: "s" columns: [x: number] }
    marks { line { x: x } }
}
`);
        const bind = viz.marks![0].bindings[0];
        expect(bind.value.kind).toBe("column");
    });

    it("parses string literal with escapes", () => {
        const viz = parse(`
visualization "e" {
    source d {
        query: "SELECT * FROM \\"quoted\\" WHERE a = 'b'"
        columns: [a: string]
    }
    marks { bar { x: a } }
}
`);
        expect(viz.sources[0].query).toContain(`"quoted"`);
    });

    it("parses comments interleaved with declarations", () => {
        const viz = parse(`
# top-level comment
visualization "c" {
    # inside a block
    source d {
        query: "s" # inline
        columns: [x: number]
    }
    marks { point { x: x } } # trailing
}
`);
        expect(viz.name).toBe("c");
    });

    it("parses negative style-padding at the grammar layer", () => {
        const viz = parse(`
visualization "n" {
    source d { query: "s" columns: [x: number] }
    marks { point { x: x } }
    style { padding: -4 }
}
`);
        expect(viz.style!.padding).toBe(-4);
    });
});

describe("parser — negatives", () => {
    it("rejects unknown top-level block", () => {
        expect(() => parse(`visualization "x" { widgets { } }`)).toThrow(
            /unknown block/,
        );
    });

    it("rejects unknown mark type", () => {
        expect(() =>
            parse(`visualization "x" {
                source d { query: "s" columns: [x: number] }
                marks { pie { x: x } }
            }`),
        ).toThrow(/unknown mark/);
    });

    it("rejects unknown column type", () => {
        expect(() =>
            parse(`visualization "x" {
                source d { query: "s" columns: [x: fancy] }
                marks { point { x: x } }
            }`),
        ).toThrow(/unknown column/);
    });

    it("rejects source without query", () => {
        expect(() =>
            parse(`visualization "x" {
                source d { columns: [x: number] }
                marks { point { x: x } }
            }`),
        ).toThrow(/'query'/);
    });

    it("rejects trailing content", () => {
        expect(() => parse(`visualization "x" { } trailing`)).toThrow(/trailing/);
    });

    it("error carries a line/column diagnostic", () => {
        try {
            parse("visualization \"x\" {\n  widgets { }\n}");
            throw new Error("should have thrown");
        } catch (err) {
            expect(err).toBeInstanceOf(VizIrParseError);
            const msg = (err as VizIrParseError).display(
                "visualization \"x\" {\n  widgets { }\n}",
            );
            expect(msg).toContain("line 2");
        }
    });
});
