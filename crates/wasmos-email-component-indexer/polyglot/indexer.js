#!/usr/bin/env node
// E8 polyglot JS leg — full plan scenario (list → search → fetch →
// compose → submit → read event).

let buf = "";
process.stdin.setEncoding("utf8");
process.stdin.on("data", (c) => (buf += c));
process.stdin.on("end", () => {
  const input = JSON.parse(buf);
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
  process.stdout.write(JSON.stringify(summary) + "\n");
});
