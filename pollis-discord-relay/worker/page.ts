// The small self-contained page the OAuth callback answers with. No scripts, no external assets.

export function escapeHtml(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

/**
 * The end of Discord's step for an app that started it with `return: "page"` (#2545): the
 * outcome, and an "Open Pollis" link to the app as a convenience. The app learns the outcome
 * on its own (the move's status, a claim's pickup), so the page works in any browser, the
 * Discord app, or on another device.
 */
export function resultPage(status: number, title: string, text: string, appLink: string): Response {
  return page(status, title, text, { href: appLink, label: "Open Pollis" });
}

export function page(status: number, title: string, text: string, link?: { href: string; label: string }): Response {
  const action = link ? `\n<a class="b" href="${escapeHtml(link.href)}">${escapeHtml(link.label)}</a>` : "";
  const html = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="referrer" content="no-referrer">
<title>${escapeHtml(title)}</title>
<style>
:root { color-scheme: light dark; }
body { margin: 0; font: 16px/1.5 system-ui, -apple-system, "Segoe UI", sans-serif; background: Canvas; color: CanvasText; }
main { max-width: 32rem; margin: 15vh auto 0; padding: 0 1rem; }
h1 { font-size: 1.375rem; margin: 0 0 0.5rem; }
p { margin: 0; opacity: 0.85; }
a.b { display: inline-block; margin-top: 1.5rem; padding: 0.75rem 1.25rem; border-radius: 0.5rem; background: #7dd3fc; color: #0b1220; text-decoration: none; font-weight: 600; }
</style>
</head>
<body>
<main>
<h1>${escapeHtml(title)}</h1>
<p>${escapeHtml(text)}</p>${action}
</main>
</body>
</html>
`;
  return new Response(html, {
    status,
    headers: {
      "content-type": "text/html; charset=utf-8",
      "cache-control": "no-store",
      "content-security-policy": "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'",
      "referrer-policy": "no-referrer",
    },
  });
}
