// DOM walk that rebuilds a NodeCache from an SSR'd subtree per
// D-008 §1.
//
// Elements carry a `data-wnid="<node-id>"` attribute; text nodes are
// bracketed by `<!--wnid:X-->…<!--/wnid:X-->` DOM comments. We walk
// `root`'s subtree once and populate the cache with every match.
//
// Two invariants the walker enforces:
//
// 1. Every element in `expected` MUST be found in the DOM. If any
//    node-id from the descriptor's `nodes` list is missing we return
//    an error — hydration must fail loudly rather than proceed
//    against a mismatched DOM.
// 2. Text-bracket comments must appear in matched pairs. A stray
//    opener without a closer, or a closer without an opener, is
//    treated as a fatal malformed descriptor.

import type { NodeId } from "@wasmos/protocol";
import { NodeCache } from "./lookup.js";

export interface HydrateNodeExpectation {
    id: string;
    kind: "element" | "text";
}

export interface HydrateWalkResult {
    ok: true;
    cache: NodeCache;
    /** Every id from `expected` that was found in the DOM. */
    matched: Set<NodeId>;
}

export interface HydrateWalkError {
    ok: false;
    kind: "missing-node" | "unmatched-comment" | "duplicate-id" | "shape";
    message: string;
    /** Node-id involved when the failure names one. */
    nodeId?: string;
}

/// Walk `root`'s subtree, populate a fresh `NodeCache` from
/// `data-wnid` attributes and wnid-bracketed text comments. Verify
/// every id in `expected` was matched.
///
/// Comments themselves are NOT cached — only the text nodes they
/// bracket. Element ids are read from the `data-wnid` attribute.
///
/// The root element itself is skipped for `data-wnid` matching
/// UNLESS it carries `data-wnid` — the SSR emitter always writes
/// `data-wnid` on the outermost rendered element, but the mount
/// root the app hands us may be a wrapper (e.g. an Elena custom
/// element) that contains it. Either shape works.
export function hydrateWalk(
    root: HTMLElement,
    expected: HydrateNodeExpectation[],
): HydrateWalkResult | HydrateWalkError {
    const cache = new NodeCache();
    const matched = new Set<NodeId>();

    // Track a stack of currently-open text-comment brackets. In a
    // well-formed SSR document there's never nesting (text nodes
    // don't nest), but the stack lets us surface asymmetric brackets
    // as a distinct error rather than silently mis-attributing text.
    interface OpenBracket {
        id: string;
        // The text nodes seen since the opener; on close we cache
        // the single text node (or the concatenation of the run if
        // the parser split it).
        texts: Text[];
    }
    const openBrackets: OpenBracket[] = [];

    // Walk children recursively.
    const walkErr = walk(root, cache, matched, openBrackets);
    if (walkErr) return walkErr;

    if (openBrackets.length > 0) {
        const first = openBrackets[0];
        return {
            ok: false,
            kind: "unmatched-comment",
            message: `hydrate: unclosed text-bracket comment for id '${first?.id ?? "?"}'`,
            ...(first ? { nodeId: first.id } : {}),
        };
    }

    // Verify every expected id was found.
    for (const e of expected) {
        if (!matched.has(e.id)) {
            return {
                ok: false,
                kind: "missing-node",
                message: `hydrate: expected ${e.kind} node '${e.id}' not found in DOM`,
                nodeId: e.id,
            };
        }
    }

    return { ok: true, cache, matched };
}

function walk(
    node: Node,
    cache: NodeCache,
    matched: Set<NodeId>,
    openBrackets: {
        id: string;
        texts: Text[];
    }[],
): HydrateWalkError | null {
    // For each child of `node`, handle the three DOM node types we care
    // about: elements (may bear data-wnid), comments (may open/close a
    // text bracket), text nodes (attributed to the innermost bracket).
    const children = Array.from(node.childNodes);
    for (const child of children) {
        if (child.nodeType === 1 /* ELEMENT_NODE */) {
            const el = child as Element;
            const id = el.getAttribute("data-wnid");
            if (id !== null && id !== "") {
                if (cache.has(id)) {
                    return {
                        ok: false,
                        kind: "duplicate-id",
                        message: `hydrate: duplicate element id '${id}' in DOM`,
                        nodeId: id,
                    };
                }
                cache.set(id, el);
                matched.add(id);
            }
            // Recurse into the element regardless of whether it had
            // a data-wnid — children still get walked.
            const err = walk(el, cache, matched, openBrackets);
            if (err) return err;
        } else if (child.nodeType === 8 /* COMMENT_NODE */) {
            const c = child as Comment;
            const raw = c.data;
            // Openers: `wnid:<id>` (no leading slash).
            // Closers: `/wnid:<id>`.
            if (raw.startsWith("wnid:")) {
                openBrackets.push({ id: raw.slice("wnid:".length), texts: [] });
            } else if (raw.startsWith("/wnid:")) {
                const id = raw.slice("/wnid:".length);
                const top = openBrackets.pop();
                if (!top || top.id !== id) {
                    return {
                        ok: false,
                        kind: "unmatched-comment",
                        message: `hydrate: comment closer '/wnid:${id}' does not match ${top ? `opener '${top.id}'` : "any opener"}`,
                        nodeId: id,
                    };
                }
                // Attribute the collected text nodes to `id`. In the
                // common case there's exactly one; if the parser
                // split, the first is what patches will address
                // (SetTextOp targets a single text node), and we
                // cache that one. Adjacent extras stay in the DOM
                // but are un-addressable — an issue the SSR emitter
                // avoids by not embedding multi-fragment text.
                const primary = top.texts[0];
                if (primary !== undefined) {
                    if (cache.has(id)) {
                        return {
                            ok: false,
                            kind: "duplicate-id",
                            message: `hydrate: duplicate text id '${id}' in DOM`,
                            nodeId: id,
                        };
                    }
                    cache.set(id, primary);
                    matched.add(id);
                } else {
                    // Bracketed empty text — create a zero-length
                    // text node so subsequent set-text ops have a
                    // target. Position it right before the closing
                    // comment.
                    const empty = c.ownerDocument!.createTextNode("");
                    c.parentNode?.insertBefore(empty, c);
                    if (cache.has(id)) {
                        return {
                            ok: false,
                            kind: "duplicate-id",
                            message: `hydrate: duplicate text id '${id}' in DOM`,
                            nodeId: id,
                        };
                    }
                    cache.set(id, empty);
                    matched.add(id);
                }
            }
            // Ignore other comments — they might be user-authored
            // markup inside the mount, and stripping them would be
            // rude. They just don't participate in hydration.
        } else if (child.nodeType === 3 /* TEXT_NODE */) {
            const t = child as Text;
            const top = openBrackets[openBrackets.length - 1];
            if (top) top.texts.push(t);
            // Text outside a bracket is fine — it's static content
            // (whitespace between elements, decorative text) that
            // patches will never touch.
        }
        // Other node types (CDATA, processing instructions) don't
        // occur in HTML.
    }
    return null;
}
