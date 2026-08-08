// Round-trip test: the compiled shape matches what
// `<vela-chart>.setVisualization` accepts. We don't mount a chart
// here (that's covered by `@wasmos/visualization`'s own tests) but
// we validate the compiled shape against the structural type the
// chart declares as its input surface.

import { describe, expect, it } from "vitest";
import { compileSource } from "./index.js";
import type { CompiledVisualizationLike } from "@wasmos/visualization";

const SRC = `
visualization "bar-plus-line" {
    source dataset {
        query: "SELECT bucket, service, latency FROM t"
        columns: [bucket: temporal, service: string, latency: number]
    }
    marks {
        bar { x: bucket, y: latency, fill: chart-categorical(service) }
        line { x: bucket, y: latency, stroke: chart-categorical(service) }
    }
    interactions {
        hover: highlight-mark
        click: emit-selection
    }
    style {
        padding: 12
        axes { chart-axis-line, chart-grid }
    }
}
`;

describe("compiled shape ↔ <vela-chart> setVisualization contract", () => {
    it("compiles to a shape assignable to CompiledVisualizationLike", () => {
        const cv = compileSource(SRC);
        // Structural assignment — the compiler enforces that
        // CompiledVisualization's fields are a superset of the
        // chart's expected surface.
        const forChart: CompiledVisualizationLike = cv;
        expect(forChart.marks).toHaveLength(2);
        expect(forChart.marks[0].type).toBe("bar");
        expect(forChart.marks[1].type).toBe("line");
        expect(forChart.interactions).toBeDefined();
        expect(forChart.interactions!.length).toBe(2);
        expect(forChart.style).toBeDefined();
        expect(forChart.style!.padding).toBe(12);
    });

    it("each encoding value carries a discriminant the chart consumes", () => {
        const cv = compileSource(SRC);
        for (const mark of cv.marks) {
            for (const enc of mark.encodings) {
                expect(["column", "role"]).toContain(enc.value.kind);
                if (enc.value.kind === "role") {
                    expect(typeof enc.value.role).toBe("string");
                    expect(typeof enc.value.domainColumn).toBe("string");
                } else {
                    expect(typeof enc.value.column).toBe("string");
                }
            }
        }
    });

    it("empty interactions round-trips as an empty array", () => {
        const cv = compileSource(`
visualization "n" {
    source d { query: "s" columns: [x: number] }
    marks { point { x: x } }
}
`);
        expect(cv.interactions).toEqual([]);
    });

    it("null padding round-trips as null (not undefined)", () => {
        const cv = compileSource(`
visualization "np" {
    source d { query: "s" columns: [x: number] }
    marks { point { x: x } }
    style { axes { chart-axis-line } }
}
`);
        expect(cv.style.padding).toBeNull();
    });
});
