// SDK resumeView continuation lane — PLAN.md §11 exit criteria.
//
// Proves the fix for the phase1-followup TODO in
// packages/sdk/src/handle.ts::resumeView: instead of throwing
// "not implemented", the SDK now routes `continuation` through the
// wire to the guest's mount call. On the guest side (counter test
// component), the descriptor `resume:<instance-name>` re-attaches
// to the existing REGISTRY entry rather than minting a new one.
//
// Two assertions run:
//   1. Mount an instance, mutate it, resume via continuation: the
//      resumed session sees the mutated state and reports the SAME
//      application-instance name. If the SDK were still short-
//      circuiting resume to a fresh mount the version would be 0
//      and the counter would not reflect the earlier increment.
//   2. Resume against an unknown descriptor: the guest returns
//      `invalid-continuation`; the SDK surfaces it as a WasmOSError
//      whose `cause.tag` names the wire-level view-error variant.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5189/";

test.describe("counter — resumeView continuation lane", () => {
    test("resume re-attaches to a live instance and observes its state", async ({
        page,
    }) => {
        const errors: string[] = [];
        page.on("pageerror", (err) => errors.push(String(err)));
        page.on("console", (msg) => {
            if (msg.type() !== "error") return;
            const text = msg.text();
            if (text.startsWith("[JS hostCall]")) return;
            errors.push(text);
        });

        await page.goto(URL);
        await expect(page.locator("html")).toHaveAttribute(
            "data-wasmos-ready",
            "",
            { timeout: 30_000 },
        );

        // Mixin has already mounted its instance under a stable key
        // by this point. Read out the SDK-visible instance list so
        // we can name the same one via continuation.
        const before = await page.evaluate(async () => {
            const t = (window as unknown as {
                __mixinTest: {
                    listInstances: () => Promise<string[]>;
                    mountLog: { viewIds: string[] };
                };
            }).__mixinTest;
            return {
                instances: await t.listInstances(),
                mountedViewId: t.mountLog.viewIds[0] ?? null,
            };
        });
        expect(before.instances).toHaveLength(1);
        expect(before.mountedViewId).not.toBeNull();
        const instanceName = before.instances[0];
        if (!instanceName) throw new Error("no instance name");

        // Drive the counter through a couple of commands via a
        // sibling session sharing the same D-006 instance-name.
        // Because the counter's REGISTRY keys by instance-name, any
        // session mounted with the same name observes and mutates
        // the same underlying state.
        await page.evaluate(async (name) => {
            const t = (window as unknown as {
                __mixinTest: {
                    // eslint-disable-next-line @typescript-eslint/no-explicit-any
                    handle: any;
                };
            }).__mixinTest;
            const session = await t.handle.mountView({
                component: "counter",
                projection: "counter",
                parameters: [{ name: "initial", value: "0" }],
                continuation: undefined,
                instanceName: name,
            });
            try {
                for (let i = 0; i < 2; i++) {
                    await session.command({
                        view: session.viewId,
                        name: "increment",
                        target: undefined,
                        payload: [
                            { name: "by", value: { tag: "integer", val: 1n } },
                        ],
                        expectedVersion: undefined,
                        idempotencyKey: crypto.randomUUID(),
                    });
                }
            } finally {
                await session.detach();
            }
        }, instanceName);

        // Resume via the continuation descriptor. The counter guest
        // encodes descriptors as `resume:<instance-name>`; the SDK
        // is agnostic to the shape and just hands it through
        // `mount-request.continuation`.
        const resumed = await page.evaluate(async (name) => {
            const t = (window as unknown as {
                __mixinTest: {
                    resumeInstance: (n: string) => Promise<{
                        viewId: string;
                        applicationInstance: string;
                        version: string;
                    }>;
                };
            }).__mixinTest;
            return await t.resumeInstance(name);
        }, instanceName);

        // Wire-level view-id may or may not equal the mixin's — the
        // counter guest today allocates one view-id per shared
        // instance so it does — but the load-bearing signal is the
        // application-instance name (D-006) plus the version having
        // advanced past 0. Both prove the resume attached to the
        // same underlying capsule-side instance rather than minting
        // a fresh one.
        expect(resumed.applicationInstance).toBe(
            `wasmos-ui-test-components/counter#${instanceName}`,
        );
        expect(BigInt(resumed.version)).toBeGreaterThanOrEqual(2n);

        // Post-resume the instance list is still exactly one entry:
        // resume MUST NOT allocate a new REGISTRY slot.
        const after = await page.evaluate(async () => {
            const t = (window as unknown as {
                __mixinTest: { listInstances: () => Promise<string[]> };
            }).__mixinTest;
            return await t.listInstances();
        });
        expect(after).toEqual(before.instances);

        expect(errors).toEqual([]);
    });

    test("resume against an unknown descriptor surfaces invalid-continuation", async ({
        page,
    }) => {
        await page.goto(URL);
        await expect(page.locator("html")).toHaveAttribute(
            "data-wasmos-ready",
            "",
            { timeout: 30_000 },
        );

        const outcome = await page.evaluate(async () => {
            const t = (window as unknown as {
                __mixinTest: {
                    resumeUnknown: () => Promise<{
                        rejected: boolean;
                        message?: string;
                        causeTag?: string | null;
                    }>;
                };
            }).__mixinTest;
            return await t.resumeUnknown();
        });

        expect(outcome.rejected).toBe(true);
        expect(outcome.causeTag).toBe("invalid-continuation");
    });
});
