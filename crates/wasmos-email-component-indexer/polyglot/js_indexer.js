// E8 polyglot JS leg — full plan scenario, WASI Preview 2 component.
import { getStdin } from "wasi:cli/stdin@0.2.6";
import { getStdout } from "wasi:cli/stdout@0.2.6";

export const run = {
  run() {
    const stdin = getStdin();
    const chunks = [];
    const limit = 65536;
    while (true) {
      try {
        const chunk = stdin.blockingRead(BigInt(limit));
        if (!chunk || chunk.length === 0) break;
        chunks.push(chunk);
      } catch (_) {
        break;
      }
    }
    const bytes = Uint8Array.from(chunks.flatMap((c) => Array.from(c)));
    const text = new TextDecoder().decode(bytes);
    if (!text.trim()) return { tag: "ok" };
    const input = JSON.parse(text);

    const mailbox_names = input.mailboxes.map((m) => m.name).sort();
    const matched = input.messages.find((m) =>
      m.subject.toLowerCase().includes("invoice"),
    );
    const attachment_round_trip_ok = !!(
      matched &&
      matched.attachment &&
      matched.attachment.bytes_b64.length > 0
    );
    const reply_subject = matched ? `Re: ${matched.subject}` : null;
    const submission_id = matched ? `sub-${matched.id}` : "sub-none";
    const submission_state = (input.event && input.event.state) || "unknown";
    const summary = {
      mailbox_names,
      matched_message_id: matched ? matched.id : null,
      attachment_round_trip_ok,
      reply_subject,
      submission_id,
      submission_state,
    };

    const stdout = getStdout();
    stdout.blockingWriteAndFlush(
      new TextEncoder().encode(JSON.stringify(summary) + "\n"),
    );
    return { tag: "ok" };
  },
};
