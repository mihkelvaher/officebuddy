// The ONE HTML sanitizer for every {@html} in the app (chat Markdown, Markdown preview, snippets, i18n).
// Rendered content can come from documents or the model, so it is treated as hostile:
//  - no styles, no event handlers, no active/embedding tags (svg, math, media, frames, forms, …)
//  - <img> only from data:/blob: (remote images would leak data via the URL) — others become a
//    "[image not loaded]" placeholder
//  - <a href> is kept but never navigates by itself: clicks go through `handleLinkClick` (links.ts),
//    and a global capturing click handler blocks any anchor navigation that slipped through.
import DOMPurify from "dompurify";
import { t } from "$lib/i18n";

const FORBID_TAGS = [
  "svg",
  "math",
  "video",
  "audio",
  "source",
  "track",
  "picture",
  "iframe",
  "frame",
  "frameset",
  "object",
  "embed",
  "form",
  "input",
  "button",
  "textarea",
  "select",
  "option",
  "link",
  "meta",
  "base",
  "style",
  "script",
  "template",
  "noscript",
  "dialog",
  "portal",
];
const FORBID_ATTR = ["style", "srcset", "sizes", "ping", "target", "background", "poster", "formaction", "action", "xlink:href", "srcdoc"];
// http(s)/mailto/file schemes, Windows drive paths, relative/absolute paths; data:/blob: only matter for <img>
const ALLOWED_URI_REGEXP = /^(?:(?:https?|mailto|file|blob):|data:image\/|[a-z]:[\\/]|[^a-z]|[a-z+.-]+(?:[^a-z+.\-:]|$))/i;
const SAFE_IMG_SRC = /^(?:data:image\/(?:png|jpe?g|gif|webp|bmp|x-emf|x-wmf|svg\+xml)[;,]|blob:)/i;
const BLOCKED = "data-ob-blocked-img";

let purify: ReturnType<typeof DOMPurify> | null = null;

function instance() {
  if (purify) return purify;
  // own instance so these hooks never leak into another DOMPurify user
  const p = DOMPurify(window);
  p.addHook("uponSanitizeAttribute", (_node, data) => {
    if (/^on/i.test(data.attrName)) data.keepAttr = false;
  });
  p.addHook("afterSanitizeAttributes", (node) => {
    const el = node as Element;
    if (!el.tagName) return;
    const tag = el.tagName.toUpperCase();
    if (tag === "IMG") {
      const src = el.getAttribute("src") ?? "";
      if (!SAFE_IMG_SRC.test(src.trim())) {
        el.removeAttribute("src");
        el.setAttribute(BLOCKED, "1");
      }
    } else if (tag === "A") {
      el.setAttribute("rel", "noopener noreferrer");
    } else if (el.hasAttribute("src")) {
      el.removeAttribute("src");
    }
  });
  purify = p;
  return p;
}

/** Sanitize untrusted HTML for {@html}. Always use this — never DOMPurify directly. */
export function sanitizeHtml(html: string): string {
  const p = instance();
  const frag = p.sanitize(html, {
    FORBID_TAGS,
    FORBID_ATTR,
    ALLOWED_URI_REGEXP,
    ALLOW_DATA_ATTR: false,
    RETURN_DOM_FRAGMENT: true,
  }) as DocumentFragment;
  for (const img of frag.querySelectorAll(`img[${BLOCKED}]`)) {
    const span = document.createElement("span");
    span.className = "img-blocked";
    span.textContent = t("md.imageBlocked");
    img.replaceWith(span);
  }
  const box = document.createElement("div");
  box.appendChild(frag);
  return box.innerHTML;
}
