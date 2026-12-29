import DOMPurify from "dompurify";
import { Marked, type Tokens } from "marked";

const escape = (text: string) =>
  text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

const marked = new Marked({
  gfm: true,
  breaks: true,
  renderer: {
    code({ text, lang }: Tokens.Code) {
      const language = (lang ?? "").trim().split(/\s+/)[0] ?? "";
      return (
        `<figure class="code"><figcaption><span>${escape(language || "text")}</span>` +
        `<button type="button" class="copy" data-copy>Copy</button></figcaption>` +
        `<pre><code>${escape(text)}</code></pre></figure>`
      );
    },
    table(token: Tokens.Table) {
      const head = token.header.map((cell) => `<th>${this.parser.parseInline(cell.tokens)}</th>`).join("");
      const rows = token.rows
        .map((row) => `<tr>${row.map((cell) => `<td>${this.parser.parseInline(cell.tokens)}</td>`).join("")}</tr>`)
        .join("");
      return `<div class="table"><table><thead><tr>${head}</tr></thead><tbody>${rows}</tbody></table></div>`;
    },
  },
});

DOMPurify.addHook("afterSanitizeAttributes", (node) => {
  if (node.tagName === "A") {
    node.setAttribute("target", "_blank");
    node.setAttribute("rel", "noopener noreferrer");
  }
});

function clean(html: string): string {
  return DOMPurify.sanitize(html, {
    ADD_ATTR: ["target", "data-copy"],
    FORBID_TAGS: ["style", "form", "input", "iframe", "img"],
  });
}

/** Text rendered lately, the oldest first. */
class Rendered {
  private html = new Map<string, string>();
  private size = 0;

  constructor(private limit: number) {}

  get(source: string, render: () => string): string {
    let html = this.html.get(source);
    if (html === undefined) {
      html = render();
      this.size += source.length + html.length;
    } else {
      this.html.delete(source);
    }
    this.html.set(source, html);
    for (const [oldest, old] of this.html) {
      if (this.size <= this.limit) break;
      this.html.delete(oldest);
      this.size -= oldest.length + old.length;
    }
    return html;
  }
}

const messages = new Rendered(4_000_000);
const blocks = new Rendered(400_000);

export function renderMarkdown(source: string): string {
  return messages.get(source, () => clean(marked.parse(source, { async: false })));
}

/** Blocks whose HTML depends on the blocks around them. */
const JOINED = new Set(["def", "html", "text"]);

/** The top-level blocks of a reply that is still being written, so only the changing one renders again. */
export function renderBlocks(source: string): string[] {
  const tokens = marked.lexer(source);
  if (tokens.some((token) => JOINED.has(token.type))) return [clean(marked.parser(tokens))];
  return tokens.filter((token) => token.type !== "space").map((token) => blocks.get(token.raw, () => clean(marked.parser([token]))));
}

const URL_PATTERN = /(https?:\/\/[^\s<>"')\]]+)/g;

const plain = new Rendered(1_000_000);

export function renderPlain(source: string): string {
  return plain.get(source, () => cleanPlain(source));
}

function cleanPlain(source: string): string {
  const html = escape(source).replace(URL_PATTERN, (url) => `<a href="${url}">${url}</a>`);
  return DOMPurify.sanitize(html.replace(/\n/g, "<br>"), { ADD_ATTR: ["target"] });
}

/** One line of Markdown, such as a table cell: links and emphasis without paragraphs. */
export function renderInline(source: string): string {
  const html = marked.parseInline(source, { async: false });
  return DOMPurify.sanitize(html, { ADD_ATTR: ["target"], ALLOWED_TAGS: ["a", "strong", "em", "code", "del", "br"] });
}
