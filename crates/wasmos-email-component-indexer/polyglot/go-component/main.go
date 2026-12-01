// E8 polyglot Go leg — full plan scenario.
package main

import (
	"encoding/json"
	"io"
	"os"
	"sort"
	"strings"
)

type Mailbox struct {
	ID   string `json:"id"`
	Name string `json:"name"`
}

type Attachment struct {
	Filename  string `json:"filename"`
	BytesB64  string `json:"bytes_b64"`
}

type Message struct {
	ID         string      `json:"id"`
	Mailbox    string      `json:"mailbox"`
	Subject    string      `json:"subject"`
	Attachment *Attachment `json:"attachment"`
}

type Event struct {
	ID    string `json:"id"`
	State string `json:"state"`
}

type Input struct {
	Mailboxes []Mailbox `json:"mailboxes"`
	Messages  []Message `json:"messages"`
	Event     *Event    `json:"event"`
}

type Summary struct {
	MailboxNames          []string `json:"mailbox_names"`
	MatchedMessageID      *string  `json:"matched_message_id"`
	AttachmentRoundTripOk bool     `json:"attachment_round_trip_ok"`
	ReplySubject          *string  `json:"reply_subject"`
	SubmissionID          string   `json:"submission_id"`
	SubmissionState       string   `json:"submission_state"`
}

func main() {
	buf, err := io.ReadAll(os.Stdin)
	if err != nil || len(buf) == 0 {
		return
	}
	var in Input
	if err := json.Unmarshal(buf, &in); err != nil {
		panic(err)
	}
	names := make([]string, 0, len(in.Mailboxes))
	for _, m := range in.Mailboxes {
		names = append(names, m.Name)
	}
	sort.Strings(names)

	var matched *Message
	for i := range in.Messages {
		if strings.Contains(strings.ToLower(in.Messages[i].Subject), "invoice") {
			matched = &in.Messages[i]
			break
		}
	}
	summary := Summary{MailboxNames: names, SubmissionID: "sub-none", SubmissionState: "unknown"}
	if matched != nil {
		summary.MatchedMessageID = &matched.ID
		rs := "Re: " + matched.Subject
		summary.ReplySubject = &rs
		summary.SubmissionID = "sub-" + matched.ID
		if matched.Attachment != nil && matched.Attachment.BytesB64 != "" {
			summary.AttachmentRoundTripOk = true
		}
	}
	if in.Event != nil {
		summary.SubmissionState = in.Event.State
	}
	enc := json.NewEncoder(os.Stdout)
	enc.SetEscapeHTML(false)
	_ = enc.Encode(summary)
}
