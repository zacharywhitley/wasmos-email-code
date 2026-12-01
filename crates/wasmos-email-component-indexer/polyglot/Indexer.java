// E8 polyglot Java leg — full plan scenario.
//
// Reads JSON on stdin, writes one summary line on stdout.

import java.io.*;
import java.util.*;

public class Indexer {
    public static void main(String[] args) throws Exception {
        StringBuilder sb = new StringBuilder();
        BufferedReader r = new BufferedReader(new InputStreamReader(System.in));
        String line;
        while ((line = r.readLine()) != null) sb.append(line);
        Map<String, Object> input = (Map<String, Object>) parse(new P(sb.toString())).value;

        // Mailboxes → sorted names.
        List<Map<String, Object>> mailboxes = (List<Map<String, Object>>) input.get("mailboxes");
        List<String> names = new ArrayList<>();
        for (Map<String, Object> m : mailboxes) names.add((String) m.get("name"));
        Collections.sort(names);

        // Search "invoice".
        List<Map<String, Object>> messages = (List<Map<String, Object>>) input.get("messages");
        Map<String, Object> matched = null;
        for (Map<String, Object> m : messages) {
            String s = (String) m.get("subject");
            if (s != null && s.toLowerCase().contains("invoice")) {
                matched = m;
                break;
            }
        }
        String matchedId = matched == null ? null : (String) matched.get("id");
        String replySubject = matched == null ? null : "Re: " + matched.get("subject");
        String submissionId = matched == null ? "sub-none" : "sub-" + matchedId;

        boolean attOk = false;
        if (matched != null && matched.get("attachment") instanceof Map<?, ?>) {
            Map<String, Object> att = (Map<String, Object>) matched.get("attachment");
            attOk = att.get("bytes_b64") instanceof String
                    && !((String) att.get("bytes_b64")).isEmpty();
        }
        String state = "unknown";
        if (input.get("event") instanceof Map<?, ?>) {
            Object s = ((Map<String, Object>) input.get("event")).get("state");
            if (s instanceof String) state = (String) s;
        }

        StringBuilder out = new StringBuilder("{\"mailbox_names\":[");
        for (int i = 0; i < names.size(); i++) {
            if (i > 0) out.append(",");
            out.append("\"").append(names.get(i)).append("\"");
        }
        out.append("],\"matched_message_id\":");
        out.append(matchedId == null ? "null" : "\"" + matchedId + "\"");
        out.append(",\"attachment_round_trip_ok\":").append(attOk);
        out.append(",\"reply_subject\":");
        out.append(replySubject == null ? "null" : "\"" + replySubject + "\"");
        out.append(",\"submission_id\":\"").append(submissionId).append("\"");
        out.append(",\"submission_state\":\"").append(state).append("\"}");
        System.out.println(out.toString());
    }

    // ---- tiny JSON parser ----
    static class P { int i; String s; P(String s) { this.s = s; } }
    static class V { Object value; V(Object v) { value = v; } }

    static V parse(P p) {
        skip(p);
        char c = p.s.charAt(p.i);
        if (c == '{') return parseObject(p);
        if (c == '[') return parseArray(p);
        if (c == '"') return new V(parseStr(p));
        if (c == '-' || Character.isDigit(c)) return new V(parseNum(p));
        if (p.s.startsWith("true", p.i)) { p.i += 4; return new V(Boolean.TRUE); }
        if (p.s.startsWith("false", p.i)) { p.i += 5; return new V(Boolean.FALSE); }
        if (p.s.startsWith("null", p.i)) { p.i += 4; return new V(null); }
        throw new RuntimeException("bad json at " + p.i);
    }
    static V parseObject(P p) {
        p.i++;
        Map<String, Object> m = new LinkedHashMap<>();
        skip(p);
        if (p.s.charAt(p.i) == '}') { p.i++; return new V(m); }
        while (true) {
            skip(p);
            String k = parseStr(p);
            skip(p); p.i++; // :
            m.put(k, parse(p).value);
            skip(p);
            char c = p.s.charAt(p.i);
            if (c == ',') { p.i++; continue; }
            if (c == '}') { p.i++; break; }
            throw new RuntimeException("bad object");
        }
        return new V(m);
    }
    static V parseArray(P p) {
        p.i++;
        List<Object> l = new ArrayList<>();
        skip(p);
        if (p.s.charAt(p.i) == ']') { p.i++; return new V(l); }
        while (true) {
            l.add(parse(p).value);
            skip(p);
            char c = p.s.charAt(p.i);
            if (c == ',') { p.i++; continue; }
            if (c == ']') { p.i++; break; }
            throw new RuntimeException("bad array");
        }
        return new V(l);
    }
    static String parseStr(P p) {
        if (p.s.charAt(p.i) != '"') throw new RuntimeException("expected string");
        p.i++;
        StringBuilder sb = new StringBuilder();
        while (p.i < p.s.length() && p.s.charAt(p.i) != '"') {
            char c = p.s.charAt(p.i);
            if (c == '\\') { p.i++; sb.append(p.s.charAt(p.i)); p.i++; }
            else { sb.append(c); p.i++; }
        }
        p.i++;
        return sb.toString();
    }
    static Number parseNum(P p) {
        int start = p.i;
        if (p.s.charAt(p.i) == '-') p.i++;
        while (p.i < p.s.length() && (Character.isDigit(p.s.charAt(p.i)) || p.s.charAt(p.i) == '.'))
            p.i++;
        String n = p.s.substring(start, p.i);
        return n.contains(".") ? Double.parseDouble(n) : Long.parseLong(n);
    }
    static void skip(P p) {
        while (p.i < p.s.length() && Character.isWhitespace(p.s.charAt(p.i))) p.i++;
    }
}
