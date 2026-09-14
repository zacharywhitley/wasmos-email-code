// tests/browser/vela-chat.spec.ts
//
// End-to-end Playwright spec for the Phase-3 chat demo — the third
// Phase-3 rewrite per docs/vela-phase-3-chat.md. Drives the golden
// path against the examples/vela-chat Vite dev server (port 5315):
//
//   1. Mount as alice (member, boot default) → three channels visible,
//      #general active, ~18 seed messages in the stream.
//   2. Alice sends a message in #general → dataset write commits →
//      message appears in the stream.
//   3. Second context loads, waits for boot → the sent message is
//      visible in page2 within one paint frame via BroadcastChannel.
//   4. Alice fires a typing event in #general → page2's typing sidebar
//      shows "Alice is typing…" → aged out after 3s, the indicator
//      disappears.
//   5. As alice (member), try to send in #admins → policy denies →
//      toast appears + no message inserted.
//   6. Sign in as carol (admin), switch to #admins → same send
//      succeeds → the message appears.
//
// Test hooks:
//   - <html data-vela-chat-ready> — the example's main.mjs sets this
//     once boot completes.
//   - data-testid="chat" on the outer grid.
//   - data-testid="channel-list" on the channel sidebar.
//   - data-testid="channel-<id>" on each channel row.
//   - data-testid="unread-<id>" on each channel's unread badge.
//   - data-testid="messages" on the message stream.
//   - data-testid="message-<id>" on each rendered message.
//   - data-testid="stream-title" on the "#channelname" header.
//   - data-testid="compose" on the compose textarea.
//   - data-testid="send" on the send button.
//   - data-testid="presence" on the presence sidebar.
//   - data-testid="presence-<user>" on each user presence row.
//   - data-testid="typing" on the typing sidebar.
//   - data-testid="typing-<user>" on each visible typing row.
//   - data-testid="badge-principal" / "badge-role" on the auth badge.
//   - data-testid="login-alice" / "login-bob" / "login-carol" /
//     "logout" on the auth buttons.
//   - data-testid="toast" on the toast element.
//   - window.__velaChat — the runtime handle a spec can drive without
//     simulating DOM interactions where it doesn't need to. Surface:
//     `sendNow(body)`, `fireTypingNow()`, `firePresenceNow()`,
//     `setCurrentChannel(id)`, `getAllMessagesForChannel(id)`,
//     `getUnreadCount(id)`, `getMemberships()`, `getPresence()`,
//     `getTyping()`, `getCurrentChannelId()`.
//
// The spec uses `sendNow` + `fireTypingNow` rather than dispatching
// real keystroke events — the debouncer + heartbeat timing would make
// the spec flaky and slow. The typing / presence surfaces are
// exercised in the demo README's manual walkthrough; the spec's job
// is to verify the mutation pipeline (write → delta → re-render),
// the policy gate, and the cross-tab fan-out. All three are drive-
// independent of the debouncer.
//
// Non-goals in this spec (deferred / covered elsewhere):
//   - Cross-engine (firefox / webkit) execution. Written to be
//     engine-neutral; enabling firefox / webkit is a follow-up per
//     playwright.config.ts's projects matrix. Chromium is the
//     shipping-required run.

import { expect, test } from "@playwright/test";

const FRONTEND = "http://127.0.0.1:5315";

test.describe("vela-chat — golden path", () => {
    test("send fans across tabs, typing indicator, admin-only channel policy gate", async ({
        browser,
    }) => {
        const context = await browser.newContext();
        const page = await context.newPage();
        const pageErrors: string[] = [];
        page.on("pageerror", (err) => pageErrors.push(String(err)));

        // ── 1. Boot as alice (member) ────────────────────────────
        await page.goto(FRONTEND);
        await page.waitForFunction(
            () =>
                document.documentElement.hasAttribute(
                    "data-vela-chat-ready",
                ),
            null,
            { timeout: 15_000 },
        );

        const chat = page.locator('[data-testid="chat"]');
        await expect(chat).toBeVisible();

        // Three channels rendered.
        await expect(page.getByTestId("channel-general")).toBeVisible();
        await expect(page.getByTestId("channel-engineering")).toBeVisible();
        await expect(page.getByTestId("channel-admins")).toBeVisible();

        // Boot default channel is #general.
        await expect(page.getByTestId("stream-title")).toHaveText("#general");

        // Badge reflects alice / member.
        await expect(page.getByTestId("badge-principal")).toHaveText("alice");
        await expect(page.getByTestId("badge-role")).toHaveText("member");

        // ── 2. Alice sends a message in #general ─────────────────
        const sendResult = await page.evaluate(async () => {
            const w = window as unknown as {
                __velaChat: {
                    sendNow(body: string): Promise<void>;
                    getAllMessagesForChannel(id: string): Array<{ body: string }>;
                };
            };
            const before = w.__velaChat.getAllMessagesForChannel("general").length;
            await w.__velaChat.sendNow("hello from alice — playwright send");
            await new Promise((r) => setTimeout(r, 50));
            const after = w.__velaChat.getAllMessagesForChannel("general").length;
            return { before, after };
        });
        expect(sendResult.after).toBe(sendResult.before + 1);

        // ── 3. Second tab sees the sent message via BroadcastChannel ──
        const page2 = await context.newPage();
        await page2.goto(FRONTEND);
        await page2.waitForFunction(
            () =>
                document.documentElement.hasAttribute(
                    "data-vela-chat-ready",
                ),
            null,
            { timeout: 15_000 },
        );

        // page2 boots with its own copy of the seed rows. The message
        // alice sent in page1 lives ONLY in page1's mock — page2 sees
        // it via a fresh send in page1 while page2 is already up.
        await page.evaluate(async () => {
            const w = window as unknown as {
                __velaChat: {
                    sendNow(body: string): Promise<void>;
                };
            };
            await w.__velaChat.sendNow("second message — cross-tab test");
        });

        // Wait for page2 to see the second message (cross-tab fan-out).
        await page2.waitForFunction(
            () => {
                const w = window as unknown as {
                    __velaChat: {
                        getAllMessagesForChannel(id: string): Array<{ body: string }>;
                    };
                };
                return w.__velaChat
                    .getAllMessagesForChannel("general")
                    .some((m) => m.body === "second message — cross-tab test");
            },
            null,
            { timeout: 5_000 },
        );

        // ── 4. Typing indicator appears on page2 ─────────────────
        // Sign in as bob on page2 so its typing sidebar doesn't filter
        // alice's typing entry out — the sidebar deliberately hides
        // self-typing so the local user doesn't watch their own
        // indicator flicker.
        await page2.getByTestId("login-bob").click();
        await expect(page2.getByTestId("badge-principal")).toHaveText("bob");
        // Fire a typing upsert from page1 (alice, current channel
        // #general). page2 should render "Alice is typing…" in its
        // typing sidebar. Wait for it, then wait for it to age out
        // (typing rows are gone once last_typed_at is >3s old).
        await page.evaluate(async () => {
            const w = window as unknown as {
                __velaChat: { fireTypingNow(): Promise<void> };
            };
            await w.__velaChat.fireTypingNow();
        });
        await expect(page2.getByTestId("typing-alice")).toBeVisible({
            timeout: 5_000,
        });
        await expect(page2.getByTestId("typing-alice")).toHaveText(
            /Alice is typing/,
        );

        // Aged out after 3s of no re-upsert.
        await expect(page2.getByTestId("typing-alice")).toHaveCount(0, {
            timeout: 8_000,
        });

        // ── 5. As alice (member), send in #admins denied ─────────
        // Navigate to #admins (alice can click the row, she just can't
        // send). Attempt a send; policy check fires → toast; message
        // count in the admins channel stays at zero.
        await page.evaluate(async () => {
            const w = window as unknown as {
                __velaChat: { setCurrentChannel(id: string): void };
            };
            w.__velaChat.setCurrentChannel("admins");
            await new Promise((r) => setTimeout(r, 50));
        });
        await expect(page.getByTestId("stream-title")).toHaveText("#admins");

        const denyResult = await page.evaluate(async () => {
            const w = window as unknown as {
                __velaChat: {
                    sendNow(body: string): Promise<void>;
                    getAllMessagesForChannel(id: string): Array<{ body: string }>;
                };
            };
            const before = w.__velaChat.getAllMessagesForChannel("admins").length;
            await w.__velaChat.sendNow("alice trying to send in admins");
            await new Promise((r) => setTimeout(r, 50));
            const after = w.__velaChat.getAllMessagesForChannel("admins").length;
            return { before, after };
        });
        expect(denyResult.before).toBe(0);
        expect(denyResult.after).toBe(0); // policy denied, no write issued.

        await expect(page.getByTestId("toast")).toHaveText(
            /You need to be a member of #admins to send messages there/,
        );

        // ── 6. Sign in as carol (admin), same send succeeds ──────
        await page.getByTestId("login-carol").click();
        await expect(page.getByTestId("badge-principal")).toHaveText("carol");
        await expect(page.getByTestId("badge-role")).toHaveText("admin");

        const carolMove = await page.evaluate(async () => {
            const w = window as unknown as {
                __velaChat: {
                    setCurrentChannel(id: string): void;
                    sendNow(body: string): Promise<void>;
                    getAllMessagesForChannel(id: string): Array<{ body: string }>;
                };
            };
            w.__velaChat.setCurrentChannel("admins");
            await new Promise((r) => setTimeout(r, 50));
            await w.__velaChat.sendNow("carol sending in admins — allowed");
            await new Promise((r) => setTimeout(r, 50));
            return {
                count: w.__velaChat.getAllMessagesForChannel("admins").length,
            };
        });
        expect(carolMove.count).toBe(1);

        // No uncaught page errors during the whole flow.
        expect(pageErrors, "no uncaught page errors").toEqual([]);
    });
});
