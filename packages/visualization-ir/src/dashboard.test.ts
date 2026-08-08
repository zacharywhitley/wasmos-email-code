// Dashboard IR tests — mirror the Rust crate's dashboard tests on
// parse, validate, compile shape, JSON round-trip, and error cases.
// Consumers should get identical semantic diagnostics between the
// Rust CLI and the pure-JS pipeline.

import { describe, expect, it } from "vitest";
import {
  compileDashboard,
  compileDashboardSource,
  compileSource,
  loadDashboard,
  MapDashboardResolver,
  parseTopLevel,
  VizIrCompileError,
  VizIrParseError,
  VizIrValidateError,
} from "./index.js";
import type { CompiledDashboard, CompiledVisualization } from "./index.js";

function simpleViz(name: string): CompiledVisualization {
  return compileSource(
    `visualization "${name}" {
        source d { query: "SELECT x FROM t" columns: [x: number] }
        marks { point { x: x } }
    }`,
  );
}

function resolver(names: string[]): MapDashboardResolver {
  const r = new MapDashboardResolver();
  for (const n of names) r.insert(n, simpleViz(n));
  return r;
}

const HEADLINE = `
dashboard "engineering-metrics" version "1.0.0" {
    require role in ("engineer", "manager", "admin")

    filter time-range {
        default: "last-24h"
        options: ["last-1h", "last-24h", "last-7d", "last-30d"]
    }

    panel "Revenue" {
        require role in ("manager", "admin")
        visualization revenue-by-region
    }

    panel "Latency p99" { visualization latency-p99 }
    panel "Error rate"  { visualization error-rate }

    panel "Top errors" {
        visualization top-errors-table
        link selection to "Error rate"
    }
}
`;

describe("dashboard parser — happy paths", () => {
    it("parses the headline dashboard example", () => {
        const top = parseTopLevel(HEADLINE);
        expect(top.kind).toBe("dashboard");
        if (top.kind !== "dashboard") return;
        const d = top.dashboard;
        expect(d.name).toBe("engineering-metrics");
        expect(d.version).toBe("1.0.0");
        expect(d.requires).toHaveLength(1);
        expect(d.requires[0].roles).toEqual([
            "engineer",
            "manager",
            "admin",
        ]);
        expect(d.filters).toHaveLength(1);
        expect(d.filters[0].name).toBe("time-range");
        expect(d.filters[0].options).toHaveLength(4);
        expect(d.panels).toHaveLength(4);
        expect(d.panels[3].selectionLinks[0].target).toBe("Error rate");
    });

    it("parses a minimal dashboard", () => {
        const top = parseTopLevel(
            `dashboard "d" { panel "p" { visualization v } }`,
        );
        expect(top.kind).toBe("dashboard");
        if (top.kind !== "dashboard") return;
        expect(top.dashboard.name).toBe("d");
        expect(top.dashboard.version).toBeNull();
    });

    it("parses import clauses", () => {
        const top = parseTopLevel(`
dashboard "d" {
    import "panels/l.viz" as l
    import "panels/e.viz" as e
    panel "L" { visualization l }
}`);
        if (top.kind !== "dashboard") throw new Error("expected dashboard");
        expect(top.dashboard.imports).toHaveLength(2);
        expect(top.dashboard.imports[0].alias).toBe("l");
        expect(top.dashboard.imports[1].path).toBe("panels/e.viz");
    });

    it("parseTopLevel accepts a visualization file too", () => {
        const src = `visualization "v" {
            source d { query: "s" columns: [x: number] }
            marks { point { x: x } }
        }`;
        const top = parseTopLevel(src);
        expect(top.kind).toBe("visualization");
    });

    it("parse() still returns a Visualization for viz files", () => {
        // Backwards-compat: existing consumers keep working.
        const cv = compileSource(`visualization "v" {
            source d { query: "s" columns: [x: number] }
            marks { point { x: x } }
        }`);
        expect(cv.name).toBe("v");
    });
});

describe("dashboard parser — negatives", () => {
    it("rejects unknown top-level construct", () => {
        expect(() => parseTopLevel(`widget "x" { }`)).toThrow(
            /visualization.*dashboard/,
        );
    });

    it("rejects unknown dashboard clause", () => {
        expect(() =>
            parseTopLevel(
                `dashboard "d" { widgets { } panel "p" { visualization v } }`,
            ),
        ).toThrow(/unknown dashboard/);
    });

    it("rejects panel missing visualization", () => {
        expect(() =>
            parseTopLevel(`dashboard "d" { panel "p" { } }`),
        ).toThrow(/'visualization/);
    });

    it("rejects filter missing default", () => {
        expect(() =>
            parseTopLevel(
                `dashboard "d" { filter f { options: ["a"] } panel "p" { visualization v } }`,
            ),
        ).toThrow(/'default'/);
    });

    it("rejects filter missing options", () => {
        expect(() =>
            parseTopLevel(
                `dashboard "d" { filter f { default: "a" } panel "p" { visualization v } }`,
            ),
        ).toThrow(/'options'/);
    });

    it("rejects duplicate visualization clause in a panel", () => {
        expect(() =>
            parseTopLevel(
                `dashboard "d" { panel "p" { visualization a visualization b } }`,
            ),
        ).toThrow(/duplicate 'visualization'/);
    });

    it("rejects import missing 'as' keyword", () => {
        expect(() =>
            parseTopLevel(
                `dashboard "d" { import "p.viz" alias panel "p" { visualization v } }`,
            ),
        ).toThrow(/'as'/);
    });

    it("parse() rejects dashboard files", () => {
        expect(() => {
            const src = `dashboard "d" { panel "p" { visualization v } }`;
            // eslint-disable-next-line @typescript-eslint/no-unused-expressions
            compileSource(src);
        }).toThrow(VizIrParseError);
    });
});

describe("dashboard compile", () => {
    it("compiles the headline dashboard to the documented shape", () => {
        const cd = compileDashboardSource(
            HEADLINE,
            resolver([
                "revenue-by-region",
                "latency-p99",
                "error-rate",
                "top-errors-table",
            ]),
        );
        expect(cd.name).toBe("engineering-metrics");
        expect(cd.version).toBe("1.0.0");
        expect(cd.dashboardAuthorization).toHaveLength(1);
        expect(cd.filters).toHaveLength(1);
        expect(cd.panels).toHaveLength(4);
        expect(cd.panels[0].title).toBe("Revenue");
        expect(cd.panels[0].authorization).toHaveLength(1);
        expect(cd.selectionGraph).toHaveLength(1);
        expect(cd.selectionGraph[0]).toEqual({
            from: "Top errors",
            to: "Error rate",
        });
        expect(cd.referencedVisualizations).toEqual([
            "error-rate",
            "latency-p99",
            "revenue-by-region",
            "top-errors-table",
        ]);
    });

    it("round-trips through JSON deterministically", () => {
        const cd = compileDashboardSource(HEADLINE, resolver([
            "revenue-by-region",
            "latency-p99",
            "error-rate",
            "top-errors-table",
        ]));
        const a = JSON.stringify(cd);
        const b = JSON.stringify(cd);
        expect(a).toBe(b);
        const decoded = JSON.parse(a) as CompiledDashboard;
        expect(decoded).toEqual(cd);
    });

    it("emits camelCase field names", () => {
        const cd = compileDashboardSource(HEADLINE, resolver([
            "revenue-by-region",
            "latency-p99",
            "error-rate",
            "top-errors-table",
        ]));
        const j = JSON.parse(JSON.stringify(cd)) as Record<string, unknown>;
        expect(j.dashboardAuthorization).toBeDefined();
        expect(j.selectionGraph).toBeDefined();
        expect(j.referencedVisualizations).toBeDefined();
        const panels = j.panels as Array<Record<string, unknown>>;
        expect(panels[0].visualizationRef).toBeDefined();
    });

    it("import alias resolves via resolver", () => {
        const src = `dashboard "d" {
            import "panels/l.viz" as latency
            panel "L" { visualization latency }
        }`;
        const cd = compileDashboardSource(src, resolver(["latency"]));
        expect(cd.panels[0].visualization.name).toBe("latency");
    });

    it("rejects undefined visualization refs", () => {
        expect(() =>
            compileDashboardSource(
                `dashboard "d" { panel "p" { visualization missing } }`,
                resolver([]),
            ),
        ).toThrow(VizIrCompileError);
    });

    it("rejects selection-link to nonexistent panel", () => {
        try {
            compileDashboardSource(
                `dashboard "d" {
                    panel "p" {
                        visualization v
                        link selection to "nowhere"
                    }
                }`,
                resolver(["v"]),
            );
            throw new Error("should have thrown");
        } catch (err) {
            expect(err).toBeInstanceOf(VizIrCompileError);
            const errs = (err as VizIrCompileError).errors;
            expect(
                errs.some((e) => e.kind === "undefined-selection-target"),
            ).toBe(true);
        }
    });

    it("rejects duplicate panel titles", () => {
        expect(() =>
            compileDashboardSource(
                `dashboard "d" {
                    panel "same" { visualization v }
                    panel "same" { visualization v }
                }`,
                resolver(["v"]),
            ),
        ).toThrow(VizIrCompileError);
    });

    it("rejects filter default not in options", () => {
        expect(() =>
            compileDashboardSource(
                `dashboard "d" {
                    filter f { default: "z", options: ["a", "b"] }
                    panel "p" { visualization v }
                }`,
                resolver(["v"]),
            ),
        ).toThrow(VizIrCompileError);
    });

    it("rejects filter with empty options", () => {
        expect(() =>
            compileDashboardSource(
                `dashboard "d" {
                    filter f { default: "a", options: [] }
                    panel "p" { visualization v }
                }`,
                resolver(["v"]),
            ),
        ).toThrow(VizIrCompileError);
    });

    it("authorization predicate matches the Rust s-expr shape", () => {
        const cd = compileDashboardSource(
            `dashboard "d" {
                require role in ("admin")
                panel "p" { visualization v }
            }`,
            resolver(["v"]),
        );
        const auth = cd.dashboardAuthorization[0];
        expect(auth.kind).toBe("require role in");
        expect(auth.roles).toEqual(["admin"]);
        expect(auth.predicate).toBe(
            '(in principal.role (role-set "admin"))',
        );
    });

    it("compileDashboard errors when source is not a dashboard", () => {
        const src = `visualization "v" {
            source d { query: "s" columns: [x: number] }
            marks { point { x: x } }
        }`;
        expect(() => compileDashboardSource(src, resolver([]))).toThrow(
            VizIrCompileError,
        );
    });

    it("directly compiles an already-parsed AST", () => {
        const top = parseTopLevel(
            `dashboard "d" { panel "P" { visualization v } }`,
        );
        if (top.kind !== "dashboard") throw new Error("expected dashboard");
        const cd = compileDashboard(top.dashboard, resolver(["v"]));
        expect(cd.panels[0].visualization.name).toBe("v");
    });

    it("panels preserve source order", () => {
        const cd = compileDashboardSource(
            `dashboard "d" {
                panel "C" { visualization v }
                panel "A" { visualization v }
                panel "B" { visualization v }
            }`,
            resolver(["v"]),
        );
        expect(cd.panels.map((p) => p.title)).toEqual(["C", "A", "B"]);
    });
});

describe("loadDashboard", () => {
    it("round-trips a compiled dashboard through JSON string", () => {
        const cd = compileDashboardSource(
            `dashboard "d" { panel "P" { visualization v } }`,
            resolver(["v"]),
        );
        const json = JSON.stringify(cd);
        const loaded = loadDashboard(json);
        expect(loaded).toEqual(cd);
    });

    it("accepts an already-parsed object", () => {
        const cd = compileDashboardSource(
            `dashboard "d" { panel "P" { visualization v } }`,
            resolver(["v"]),
        );
        const loaded = loadDashboard(JSON.parse(JSON.stringify(cd)));
        expect(loaded.name).toBe("d");
    });

    it("rejects a payload missing required fields", () => {
        expect(() => loadDashboard({ name: "d" })).toThrow(TypeError);
    });

    it("rejects a payload without a string name", () => {
        expect(() =>
            loadDashboard({
                name: null,
                panels: [],
                filters: [],
                dashboardAuthorization: [],
                selectionGraph: [],
                referencedVisualizations: [],
            }),
        ).toThrow(TypeError);
    });
});

describe("validateDashboard: standalone", () => {
    it("all-errors-in-one-pass mirrors Rust behaviour", () => {
        // Deliberately introduce several distinct failures.
        try {
            compileDashboardSource(
                `dashboard "d" {
                    filter f { default: "z", options: ["a"] }
                    panel "same" { visualization missing-a }
                    panel "same" {
                        visualization missing-b
                        link selection to "nowhere"
                    }
                }`,
                resolver([]),
            );
            throw new Error("should have thrown");
        } catch (err) {
            expect(err).toBeInstanceOf(VizIrCompileError);
            const errs = (err as VizIrCompileError).errors as VizIrValidateError[];
            // Expect >=5 distinct errors (duplicate title + 2 undef
            // refs + selection target + default not in options).
            expect(errs.length).toBeGreaterThanOrEqual(5);
        }
    });
});
