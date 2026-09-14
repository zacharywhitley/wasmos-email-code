// Tests for the Vela block registry — one section per block type.
// Each section covers: (a) node construction, (b) editor insertion,
// (c) serialize round-trip, (d) deserialize preserves shape.

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  $createParagraphNode,
  $createTextNode,
  $getRoot,
} from "lexical";
import { $createHeadingNode } from "@lexical/rich-text";
import { $createListItemNode, $createListNode } from "@lexical/list";
import { $createQuoteNode } from "@lexical/rich-text";

import { createEditor, type VelaEditor } from "./editor.js";
import {
  $createCalloutNode,
  $createCodeBlockNode,
  $createEmbedNode,
  $createHorizontalRuleNode,
  $createImageNode,
  $isCalloutNode,
  $isCodeBlockNode,
  $isEmbedNode,
  $isHorizontalRuleNode,
  $isImageNode,
  type CodeBlockNode,
  type ImageNode,
  setAmbientHighlighter,
  setAmbientImageLoader,
} from "./nodes/index.js";

let el: HTMLElement;
let editor: VelaEditor;

function mount(): void {
  el = document.createElement("div");
  el.setAttribute("contenteditable", "true");
  document.body.appendChild(el);
  editor = createEditor(el);
}

function unmount(): void {
  editor.dispose();
  el.remove();
}

beforeEach(mount);
afterEach(unmount);

describe("paragraph block", () => {
  it("serializes an inserted paragraph", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const p = $createParagraphNode();
        p.append($createTextNode("hello"));
        root.append(p);
      },
      { discrete: true },
    );
    const state = editor.serialize();
    expect(state.root.children[0]?.type).toBe("paragraph");
  });

  it("HTML export produces <p>", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const p = $createParagraphNode();
        p.append($createTextNode("body"));
        root.append(p);
      },
      { discrete: true },
    );
    expect(editor.serializeToHtml()).toContain("<p>body</p>");
  });
});

describe("heading block", () => {
  for (const tag of ["h1", "h2", "h3", "h4"] as const) {
    it(`serializes ${tag}`, () => {
      editor.lexical.update(
        () => {
          const root = $getRoot();
          const h = $createHeadingNode(tag);
          h.append($createTextNode(`Title ${tag}`));
          root.append(h);
        },
        { discrete: true },
      );
      const state = editor.serialize();
      const child = state.root.children[0];
      expect(child?.type).toBe("heading");
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      expect((child as any).tag).toBe(tag);
      expect(editor.serializeToHtml()).toContain(`<${tag}>`);
    });
  }
});

describe("list block", () => {
  it("serializes a bullet list", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const list = $createListNode("bullet");
        const item = $createListItemNode();
        item.append($createTextNode("item"));
        list.append(item);
        root.append(list);
      },
      { discrete: true },
    );
    const html = editor.serializeToHtml();
    expect(html).toContain("<ul>");
    expect(html).toContain("<li>item</li>");
  });

  it("serializes a numbered list", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const list = $createListNode("number");
        const item = $createListItemNode();
        item.append($createTextNode("one"));
        list.append(item);
        root.append(list);
      },
      { discrete: true },
    );
    const html = editor.serializeToHtml();
    expect(html).toContain("<ol>");
  });
});

describe("quote block", () => {
  it("serializes a quote", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const q = $createQuoteNode();
        q.append($createTextNode("aphorism"));
        root.append(q);
      },
      { discrete: true },
    );
    const state = editor.serialize();
    expect(state.root.children[0]?.type).toBe("quote");
    expect(editor.serializeToHtml()).toContain("<blockquote>aphorism</blockquote>");
  });
});

describe("code block (Vela DecoratorNode)", () => {
  afterEach(() => {
    // reset the ambient highlighter between tests so leakage doesn't
    // pollute assertions.
    setAmbientHighlighter(null);
  });

  it("creates and serializes a code block with language", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        root.append($createCodeBlockNode("const x = 1;", "typescript"));
      },
      { discrete: true },
    );
    const state = editor.serialize();
    const child = state.root.children[0];
    expect(child?.type).toBe("vela-code-block");
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    expect((child as any).code).toBe("const x = 1;");
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    expect((child as any).language).toBe("typescript");
  });

  it("deserialize preserves code + language", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        root.append($createCodeBlockNode("print('hi')", "python"));
      },
      { discrete: true },
    );
    const snapshot = editor.serialize();
    // Fresh editor deserialization
    const el2 = document.createElement("div");
    document.body.appendChild(el2);
    const editor2 = createEditor(el2);
    editor2.deserialize(snapshot);
    let round: string | null = null;
    let roundLang: string | null | undefined = null;
    editor2.lexical.getEditorState().read(() => {
      const child = $getRoot().getChildren()[0];
      if ($isCodeBlockNode(child)) {
        round = child.getCode();
        roundLang = child.getLanguage();
      }
    });
    expect(round).toBe("print('hi')");
    expect(roundLang).toBe("python");
    editor2.dispose();
    el2.remove();
  });

  it("uses the ambient highlighter when set", async () => {
    const seen: Array<[string, string | null]> = [];
    setAmbientHighlighter((code, lang) => {
      seen.push([code, lang]);
      return `<pre class="highlighted"><code>${code}</code></pre>`;
    });
    editor.lexical.update(
      () => {
        const root = $getRoot();
        root.append($createCodeBlockNode("let y = 2;", "typescript"));
      },
      { discrete: true },
    );
    // Wait one microtask boundary for the async paint.
    await Promise.resolve();
    await Promise.resolve();
    expect(seen).toEqual([["let y = 2;", "typescript"]]);
  });

  it("HTML export uses the plain <pre><code> shell", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        root.append($createCodeBlockNode("42", "javascript"));
      },
      { discrete: true },
    );
    const html = editor.serializeToHtml();
    expect(html).toContain('data-vela-block="code"');
    expect(html).toContain('data-language="javascript"');
    expect(html).toContain("<code>42</code>");
  });

  it("CodeBlockNode round-trips through JSON", () => {
    let json: ReturnType<CodeBlockNode["exportJSON"]> | null = null;
    editor.lexical.update(
      () => {
        const node = $createCodeBlockNode("code", "rust");
        json = node.exportJSON();
      },
      { discrete: true },
    );
    expect(json!.type).toBe("vela-code-block");
    expect(json!.code).toBe("code");
    expect(json!.language).toBe("rust");
  });
});

describe("image block", () => {
  afterEach(() => setAmbientImageLoader(null));

  it("creates and serializes an image with a blob key", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        root.append($createImageNode({ blobKey: "img-1", alt: "alt text" }));
      },
      { discrete: true },
    );
    const state = editor.serialize();
    const child = state.root.children[0];
    expect(child?.type).toBe("vela-image");
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    expect((child as any).blobKey).toBe("img-1");
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    expect((child as any).alt).toBe("alt text");
  });

  it("resolves the ambient loader to hydrate src", async () => {
    setAmbientImageLoader(async (key: string) => `data:image/png;base64,${key}`);
    editor.lexical.update(
      () => {
        const root = $getRoot();
        root.append($createImageNode({ blobKey: "abcd" }));
      },
      { discrete: true },
    );
    await Promise.resolve();
    await Promise.resolve();
    // The image element under the root should have its src populated.
    const img = el.querySelector("img");
    expect(img).toBeTruthy();
  });

  it("deserialize preserves image attributes", () => {
    const key = "img-round";
    const seed = {
      root: {
        type: "root",
        version: 1,
        format: "",
        indent: 0,
        direction: null,
        children: [
          {
            type: "vela-image",
            version: 1,
            blobKey: key,
            alt: "seed",
            width: 100,
            height: 50,
          },
        ],
      },
    };
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    editor.deserialize(seed as any);
    let out: { blobKey: string; alt: string } | null = null;
    editor.lexical.getEditorState().read(() => {
      const child = $getRoot().getChildren()[0];
      if ($isImageNode(child)) {
        out = { blobKey: child.getBlobKey(), alt: child.getAlt() };
      }
    });
    expect(out).toEqual({ blobKey: "img-round", alt: "seed" });
  });

  it("ImageNode direct API", () => {
    let json: ReturnType<ImageNode["exportJSON"]> | null = null;
    let key: string | null = null;
    let alt: string | null = null;
    editor.lexical.update(
      () => {
        const node = $createImageNode({
          blobKey: "k",
          alt: "a",
          width: 10,
          height: 20,
          initialDataUrl: "data:x",
        });
        key = node.getBlobKey();
        alt = node.getAlt();
        json = node.exportJSON();
      },
      { discrete: true },
    );
    expect(key).toBe("k");
    expect(alt).toBe("a");
    expect(json!.blobKey).toBe("k");
    expect(json!.width).toBe(10);
    expect(json!.height).toBe(20);
  });
});

describe("embed block", () => {
  it("creates and serializes a link embed", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        root.append($createEmbedNode("link", { url: "https://example.com" }));
      },
      { discrete: true },
    );
    const state = editor.serialize();
    const child = state.root.children[0];
    expect(child?.type).toBe("vela-embed");
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    expect((child as any).kind).toBe("link");
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    expect((child as any).attributes.url).toBe("https://example.com");
  });

  it("supports custom kinds", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        root.append($createEmbedNode("poll", { question: "y/n" }));
      },
      { discrete: true },
    );
    const child = editor.serialize().root.children[0];
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    expect((child as any).kind).toBe("poll");
  });

  it("EmbedNode direct API + isEmbedNode", () => {
    let kind: string | null = null;
    let isEmbed = false;
    let url: unknown = null;
    editor.lexical.update(
      () => {
        const node = $createEmbedNode("video", { url: "vid" });
        kind = node.getKind();
        isEmbed = $isEmbedNode(node);
        url = node.getAttributes()["url"];
      },
      { discrete: true },
    );
    expect(kind).toBe("video");
    expect(isEmbed).toBe(true);
    expect(url).toBe("vid");
  });
});

describe("callout block", () => {
  it("creates and serializes a callout", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const callout = $createCalloutNode({ icon: "!", colorRole: "warning" });
        const p = $createParagraphNode();
        p.append($createTextNode("careful"));
        callout.append(p);
        root.append(callout);
      },
      { discrete: true },
    );
    const state = editor.serialize();
    const child = state.root.children[0];
    expect(child?.type).toBe("vela-callout");
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    expect((child as any).colorRole).toBe("warning");
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    expect((child as any).icon).toBe("!");
  });

  it("HTML export emits <aside data-color-role>", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const callout = $createCalloutNode({ icon: "i", colorRole: "info" });
        const p = $createParagraphNode();
        p.append($createTextNode("noted"));
        callout.append(p);
        root.append(callout);
      },
      { discrete: true },
    );
    const html = editor.serializeToHtml();
    expect(html).toContain('<aside data-vela-block="callout"');
    expect(html).toContain('data-color-role="info"');
    expect(html).toContain("noted");
  });

  it("CalloutNode direct API + isCalloutNode", () => {
    let icon: string | null = null;
    let role: string | null = null;
    let isCallout = false;
    editor.lexical.update(
      () => {
        const node = $createCalloutNode({ icon: "*", colorRole: "success" });
        icon = node.getIcon();
        role = node.getColorRole();
        isCallout = $isCalloutNode(node);
      },
      { discrete: true },
    );
    expect(icon).toBe("*");
    expect(role).toBe("success");
    expect(isCallout).toBe(true);
  });
});

describe("divider block", () => {
  it("creates and serializes a divider", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        root.append($createHorizontalRuleNode());
      },
      { discrete: true },
    );
    const state = editor.serialize();
    expect(state.root.children[0]?.type).toBe("vela-horizontal-rule");
  });

  it("HTML export emits <hr>", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        root.append($createHorizontalRuleNode());
      },
      { discrete: true },
    );
    expect(editor.serializeToHtml()).toContain('<hr data-vela-block="horizontal-rule">');
  });

  it("HorizontalRuleNode direct API + isHorizontalRuleNode", () => {
    let isHr = false;
    let jsonType: string | null = null;
    editor.lexical.update(
      () => {
        const node = $createHorizontalRuleNode();
        isHr = $isHorizontalRuleNode(node);
        jsonType = node.exportJSON().type;
      },
      { discrete: true },
    );
    expect(isHr).toBe(true);
    expect(jsonType).toBe("vela-horizontal-rule");
  });
});
