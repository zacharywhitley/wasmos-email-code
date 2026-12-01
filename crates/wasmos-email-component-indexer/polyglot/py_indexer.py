"""E8 polyglot Python leg — full plan scenario."""
import json
import sys


def _process(data):
    mailbox_names = sorted(m["name"] for m in data["mailboxes"])
    matched = next(
        (m for m in data["messages"] if "invoice" in m["subject"].lower()),
        None,
    )
    attachment_round_trip_ok = bool(
        matched
        and matched.get("attachment")
        and matched["attachment"].get("bytes_b64")
    )
    reply_subject = f"Re: {matched['subject']}" if matched else None
    submission_id = f"sub-{matched['id']}" if matched else "sub-none"
    submission_state = (data.get("event") or {}).get("state", "unknown")
    return {
        "mailbox_names": mailbox_names,
        "matched_message_id": matched["id"] if matched else None,
        "attachment_round_trip_ok": attachment_round_trip_ok,
        "reply_subject": reply_subject,
        "submission_id": submission_id,
        "submission_state": submission_state,
    }


def main():
    data = json.load(sys.stdin)
    print(json.dumps(_process(data), separators=(",", ":")))


class Run:
    def run(self):
        try:
            data = json.load(sys.stdin)
        except Exception:
            return
        sys.stdout.write(json.dumps(_process(data), separators=(",", ":")) + "\n")


if __name__ == "__main__":
    main()
