// Compile + validate tests — parity with the Rust integration tests.

import { describe, expect, it } from "vitest";
import {
    ChartPaletteRoles,
    compileSource,
    VizIrCompileError,
    VizIrParseError,
} from "./index.js";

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

describe("compile", () => {
    it("compiles the headline example to the documented shape", () => {
        const cv = compileSource(HEADLINE);
        expect(cv.name).toBe("requests");
        expect(cv.sources).toHaveLength(1);
        expect(cv.marks).toHaveLength(1);
        expect(cv.marks[0].type).toBe("bar");
        expect(cv.marks[0].encodings).toHaveLength(3);
        expect(cv.interactions).toHaveLength(2);
        expect(cv.style.padding).toBe(24);
        expect(cv.style.axisRoles).toEqual(["chart-axis-line", "chart-grid"]);
        expect(cv.requiredRoles).toEqual([
            "chart-axis-line",
            "chart-categorical",
            "chart-grid",
        ]);
    });

    it("round-trips through JSON deterministically", () => {
        const cv = compileSource(HEADLINE);
        const a = JSON.stringify(cv);
        const b = JSON.stringify(cv);
        expect(a).toBe(b);
        const decoded = JSON.parse(a);
        expect(decoded).toEqual(cv);
    });

    it("emits camelCase field names", () => {
        const cv = compileSource(HEADLINE);
        const j: Record<string, unknown> = JSON.parse(JSON.stringify(cv));
        expect(j.requiredRoles).toBeDefined();
        const style = j.style as Record<string, unknown>;
        expect(style.axisRoles).toBeDefined();
        // Encoding value has a `kind` discriminant.
        const marks = j.marks as Array<{
            encodings: Array<{ value: { kind: string } }>;
        }>;
        expect(marks[0].encodings[0].value.kind).toBeDefined();
    });

    it("emits role encoding for role-fn bindings", () => {
        const cv = compileSource(`
visualization "r" {
    source d { query: "s" columns: [a: number, s: string] }
    marks { bar { x: a, fill: chart-categorical(s) } }
}
`);
        expect(cv.marks[0].encodings[1].value).toEqual({
            kind: "role",
            role: "chart-categorical",
            domainColumn: "s",
        });
    });

    it("emits column encoding for column-ref bindings", () => {
        const cv = compileSource(`
visualization "r" {
    source d { query: "s" columns: [x: number, y: number] }
    marks { line { x: x, y: y } }
}
`);
        expect(cv.marks[0].encodings[0].value).toEqual({
            kind: "column",
            column: "x",
        });
    });

    it("preserves the source query verbatim", () => {
        const cv = compileSource(`
visualization "v" {
    source d {
        query: "SELECT * FROM t WHERE ts > NOW() - INTERVAL '1 hour'"
        columns: [x: number]
    }
    marks { point { x: x } }
}
`);
        expect(cv.sources[0].query).toContain("INTERVAL '1 hour'");
    });

    it("deduplicates and sorts required roles", () => {
        const cv = compileSource(`
visualization "d" {
    source d { query: "s" columns: [a: number, s: string] }
    marks {
        bar { x: a, fill: chart-categorical(s) }
        scatter { x: a, y: a, fill: chart-categorical(s) }
    }
}
`);
        expect(cv.requiredRoles).toEqual(["chart-categorical"]);
    });

    it("required roles empty when no role fn or axes referenced", () => {
        const cv = compileSource(`
visualization "n" {
    source d { query: "s" columns: [a: number, b: number] }
    marks { scatter { x: a, y: b } }
}
`);
        expect(cv.requiredRoles).toEqual([]);
    });

    it("rejects undefined-column references", () => {
        try {
            compileSource(`
visualization "e" {
    source d { query: "s" columns: [x: number] }
    marks { point { x: not_a_column } }
}
`);
            throw new Error("should have thrown");
        } catch (err) {
            expect(err).toBeInstanceOf(VizIrCompileError);
            const e = err as VizIrCompileError;
            expect(e.errors[0].kind).toBe("undefined-column");
        }
    });

    it("rejects unknown roles at the marks layer", () => {
        expect(() =>
            compileSource(`
visualization "e" {
    source d { query: "s" columns: [x: number] }
    marks { bar { x: x, fill: chart-nonsense(x) } }
}
`),
        ).toThrow(VizIrCompileError);
    });

    it("rejects unknown roles in style axes", () => {
        expect(() =>
            compileSource(`
visualization "e" {
    source d { query: "s" columns: [x: number] }
    marks { point { x: x } }
    style { axes { not-a-role } }
}
`),
        ).toThrow(VizIrCompileError);
    });

    it("rejects duplicate source names", () => {
        expect(() =>
            compileSource(`
visualization "e" {
    source a { query: "1" columns: [x: number] }
    source a { query: "2" columns: [y: number] }
    marks { point { x: x } }
}
`),
        ).toThrow(VizIrCompileError);
    });

    it("rejects unknown mark channel", () => {
        expect(() =>
            compileSource(`
visualization "e" {
    source d { query: "s" columns: [a: number] }
    marks { bar { angle: a } }
}
`),
        ).toThrow(VizIrCompileError);
    });

    it("rejects visualization with no marks", () => {
        expect(() =>
            compileSource(`
visualization "e" {
    source d { query: "s" columns: [x: number] }
}
`),
        ).toThrow(VizIrCompileError);
    });

    it("compile-error display renders every error on its own line", () => {
        const src = `visualization "e" {
    source d { query: "s" columns: [x: number] }
    marks { bar { fill: chart-nonsense(missing) } }
}`;
        try {
            compileSource(src);
            throw new Error("should have thrown");
        } catch (err) {
            expect(err).toBeInstanceOf(VizIrCompileError);
            const msg = (err as VizIrCompileError).display(src);
            expect(msg).toContain("chart-nonsense");
            expect(msg).toContain("missing");
        }
    });

    it("accepts a custom role catalog", () => {
        const custom = new ChartPaletteRoles([
            "chart-categorical",
            "chart-axis-line",
            "chart-grid",
        ]);
        // Missing the sequential role → should fail.
        expect(() =>
            compileSource(
                `visualization "x" {
                    source d { query: "s" columns: [x: number] }
                    marks { bar { x: x, fill: chart-sequential(x) } }
                }`,
                custom,
            ),
        ).toThrow(VizIrCompileError);
    });

    it("parse-error bubbles up as VizIrParseError, not compile error", () => {
        expect(() =>
            compileSource(`visualization "x" { widgets { } }`),
        ).toThrow(VizIrParseError);
    });
});
