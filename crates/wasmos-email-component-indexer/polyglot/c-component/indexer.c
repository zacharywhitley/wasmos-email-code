// E8 polyglot C leg — full plan scenario.
// Reads JSON on stdin (shared scenario input), writes one canonical
// summary line on stdout. Hand-rolled tiny JSON parser.
//
// The scenario:
//   input = {
//     "mailboxes": [...],
//     "messages": [{id, mailbox, subject, attachment: {...} | null}, ...],
//     "event": {"id", "state"}
//   }
//   output = {mailbox_names (sorted), matched_message_id,
//             attachment_round_trip_ok, reply_subject,
//             submission_id, submission_state}

#include <ctype.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static char buf[1 << 20];

typedef struct { const char *s; size_t i; size_t n; } P;
static void skip(P *p) { while (p->i < p->n && isspace((unsigned char)p->s[p->i])) p->i++; }
static int peek(P *p) { return p->i < p->n ? (unsigned char)p->s[p->i] : -1; }

static int read_str(P *p, char *out, size_t cap) {
    skip(p);
    if (peek(p) != '"') return -1;
    p->i++;
    size_t o = 0;
    while (p->i < p->n && p->s[p->i] != '"') {
        if (p->s[p->i] == '\\' && p->i + 1 < p->n) p->i++;
        if (o + 1 < cap) out[o++] = p->s[p->i];
        p->i++;
    }
    if (p->i < p->n) p->i++;
    out[o] = 0;
    return (int)o;
}

static void skip_val(P *p); // forward

static void skip_until_balanced(P *p, char open, char close) {
    int depth = 0;
    while (p->i < p->n) {
        char c = p->s[p->i];
        if (c == '"') {
            p->i++;
            while (p->i < p->n && p->s[p->i] != '"') {
                if (p->s[p->i] == '\\' && p->i + 1 < p->n) p->i++;
                p->i++;
            }
            if (p->i < p->n) p->i++;
            continue;
        }
        if (c == open) depth++;
        if (c == close) { depth--; p->i++; if (depth == 0) return; continue; }
        p->i++;
    }
}

static void skip_val(P *p) {
    skip(p);
    int c = peek(p);
    if (c == '{') { p->i++; skip_until_balanced(p, '{', '}'); return; }
    if (c == '[') { p->i++; skip_until_balanced(p, '[', ']'); return; }
    if (c == '"') { char tmp[2]; read_str(p, tmp, sizeof(tmp)); return; }
    while (p->i < p->n && !strchr(",}]", p->s[p->i])) p->i++;
}

static char matched_id[128];
static char matched_subject[256];
static int matched_found = 0;
static int attachment_ok = 0;

static int lc_contains(const char *s, const char *needle) {
    for (const char *p = s; *p; p++) {
        int m = 1;
        for (size_t k = 0; needle[k]; k++) {
            if (!p[k] || tolower((unsigned char)p[k]) != tolower((unsigned char)needle[k])) {
                m = 0;
                break;
            }
        }
        if (m) return 1;
    }
    return 0;
}

static void parse_message(P *p) {
    if (peek(p) != '{') return;
    p->i++;
    char id[128] = "", mailbox[128] = "", subject[256] = "";
    int has_att_bytes = 0;
    while (1) {
        skip(p);
        if (peek(p) == '}') { p->i++; break; }
        char key[64];
        if (read_str(p, key, sizeof(key)) < 0) return;
        skip(p);
        if (peek(p) == ':') p->i++;
        skip(p);
        if (!strcmp(key, "id")) {
            read_str(p, id, sizeof(id));
        } else if (!strcmp(key, "mailbox")) {
            read_str(p, mailbox, sizeof(mailbox));
        } else if (!strcmp(key, "subject")) {
            read_str(p, subject, sizeof(subject));
        } else if (!strcmp(key, "attachment")) {
            // null or {filename, bytes_b64}
            if (peek(p) == 'n') {
                p->i += 4;
            } else if (peek(p) == '{') {
                p->i++;
                while (1) {
                    skip(p);
                    if (peek(p) == '}') { p->i++; break; }
                    char ak[64];
                    read_str(p, ak, sizeof(ak));
                    skip(p); if (peek(p) == ':') p->i++;
                    if (!strcmp(ak, "bytes_b64")) {
                        char b[256];
                        read_str(p, b, sizeof(b));
                        if (strlen(b) > 0) has_att_bytes = 1;
                    } else {
                        skip_val(p);
                    }
                    skip(p); if (peek(p) == ',') p->i++;
                }
            } else {
                skip_val(p);
            }
        } else {
            skip_val(p);
        }
        skip(p); if (peek(p) == ',') p->i++;
    }
    if (!matched_found && lc_contains(subject, "invoice")) {
        strncpy(matched_id, id, sizeof(matched_id) - 1);
        strncpy(matched_subject, subject, sizeof(matched_subject) - 1);
        attachment_ok = has_att_bytes;
        matched_found = 1;
    }
    (void)mailbox;
}

#define MAX_NAMES 32
#define NAME_LEN 128
static char mailbox_names[MAX_NAMES][NAME_LEN];
static int n_mailboxes = 0;

static int cmp_names(const void *a, const void *b) {
    return strcmp((const char *)a, (const char *)b);
}

int main(void) {
    size_t n = fread(buf, 1, sizeof(buf) - 1, stdin);
    if (!n) return 0;
    buf[n] = 0;
    P p = { .s = buf, .i = 0, .n = n };
    char event_state[64] = "unknown";

    skip(&p);
    if (peek(&p) != '{') return 1;
    p.i++;
    while (1) {
        skip(&p);
        if (peek(&p) == '}') { p.i++; break; }
        char key[64];
        read_str(&p, key, sizeof(key));
        skip(&p); if (peek(&p) == ':') p.i++;
        skip(&p);
        if (!strcmp(key, "mailboxes")) {
            if (peek(&p) == '[') {
                p.i++;
                while (1) {
                    skip(&p);
                    if (peek(&p) == ']') { p.i++; break; }
                    if (peek(&p) == '{') {
                        p.i++;
                        while (1) {
                            skip(&p);
                            if (peek(&p) == '}') { p.i++; break; }
                            char mk[32];
                            read_str(&p, mk, sizeof(mk));
                            skip(&p); if (peek(&p) == ':') p.i++;
                            if (!strcmp(mk, "name") && n_mailboxes < MAX_NAMES) {
                                read_str(&p, mailbox_names[n_mailboxes], NAME_LEN);
                                n_mailboxes++;
                            } else {
                                skip_val(&p);
                            }
                            skip(&p); if (peek(&p) == ',') p.i++;
                        }
                    }
                    skip(&p); if (peek(&p) == ',') p.i++;
                }
            }
        } else if (!strcmp(key, "messages")) {
            if (peek(&p) == '[') {
                p.i++;
                while (1) {
                    skip(&p);
                    if (peek(&p) == ']') { p.i++; break; }
                    parse_message(&p);
                    skip(&p); if (peek(&p) == ',') p.i++;
                }
            }
        } else if (!strcmp(key, "event")) {
            if (peek(&p) == '{') {
                p.i++;
                while (1) {
                    skip(&p);
                    if (peek(&p) == '}') { p.i++; break; }
                    char ek[64];
                    read_str(&p, ek, sizeof(ek));
                    skip(&p); if (peek(&p) == ':') p.i++;
                    if (!strcmp(ek, "state")) {
                        read_str(&p, event_state, sizeof(event_state));
                    } else {
                        skip_val(&p);
                    }
                    skip(&p); if (peek(&p) == ',') p.i++;
                }
            }
        } else {
            skip_val(&p);
        }
        skip(&p); if (peek(&p) == ',') p.i++;
    }

    qsort(mailbox_names, n_mailboxes, NAME_LEN, cmp_names);

    // Emit canonical summary.
    printf("{\"mailbox_names\":[");
    for (int i = 0; i < n_mailboxes; i++) {
        if (i) printf(",");
        printf("\"%s\"", mailbox_names[i]);
    }
    printf("],\"matched_message_id\":");
    if (matched_found) printf("\"%s\"", matched_id);
    else printf("null");
    printf(",\"attachment_round_trip_ok\":%s", attachment_ok ? "true" : "false");
    printf(",\"reply_subject\":");
    if (matched_found) printf("\"Re: %s\"", matched_subject);
    else printf("null");
    printf(",\"submission_id\":\"");
    if (matched_found) printf("sub-%s", matched_id);
    else printf("sub-none");
    printf("\",\"submission_state\":\"%s\"}\n", event_state);
    return 0;
}
