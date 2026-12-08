// The one copy-to-clipboard button for every page (#1731). Include it with
// <script src="copy.js"></script>; it needs no other setup.
//
// Markup, on any <button>:
//   data-copy="value"          copies this value (escape it like any attribute), or
//   data-copy-from="element-id" copies that element's text (an install command).
//   data-copied-label="Copied" optional: the button's text while it shows the confirmation.
//
// Command blocks (#2456): every runnable command on the site is written as
//   <div class="install-block"><code class="install-cmd">command</code></div>
// and this script adds the copy button (copy and check icons) to each one, so
// the button markup lives here and nowhere else. The button is labelled
// "Copy <first word> command"; data-copy-label on the <code> overrides it.
// Without JS the block is still a plain, selectable command.
//
// After a successful copy the button carries `data-copied` for COPIED_MS; each
// page styles that state in CSS (a check icon, an accent border), and a polite
// live region announces "Copied". If the clipboard is unavailable or denied
// nothing changes: the value stays on the page to select by hand.
(function () {
  var COPIED_MS = 1500;
  var ICONS =
    '<svg class="install-copy-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"' +
    ' stroke-linecap="round" stroke-linejoin="round" width="18" height="18" aria-hidden="true">' +
    '<rect x="9" y="9" width="13" height="13" rx="2"/>' +
    '<path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>' +
    '<svg class="install-copy-check" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5"' +
    ' stroke-linecap="round" stroke-linejoin="round" width="18" height="18" aria-hidden="true">' +
    '<polyline points="20 6 9 17 4 12"/></svg>';
  var nextId = 0;
  var status = null;

  function labelFor(code) {
    var custom = code.getAttribute("data-copy-label");
    if (custom) {
      return custom;
    }
    var first = (code.textContent || "").trim().split(/\s+/)[0] || "";
    return first ? "Copy " + first + " command" : "Copy command";
  }

  // Give every command block without a button its copy button. A script that
  // renders blocks later calls window.pollisCommandBlocks(container).
  function enhance(root) {
    var codes = (root && root.querySelectorAll ? root : document).querySelectorAll(
      ".install-block > code.install-cmd"
    );
    for (var i = 0; i < codes.length; i++) {
      var code = codes[i];
      var block = code.parentNode;
      if (block.querySelector("button.install-copy")) {
        continue;
      }
      if (!code.id) {
        nextId += 1;
        code.id = "cmd-" + nextId;
      }
      var btn = document.createElement("button");
      btn.setAttribute("type", "button");
      btn.className = "install-copy";
      btn.setAttribute("data-copy-from", code.id);
      btn.setAttribute("aria-label", labelFor(code));
      btn.setAttribute("title", "Copy");
      btn.innerHTML = ICONS;
      block.appendChild(btn);
    }
  }

  function announce(text) {
    if (!document.body) {
      return;
    }
    if (!status) {
      status = document.createElement("span");
      status.className = "visually-hidden";
      status.setAttribute("role", "status");
      status.setAttribute("aria-live", "polite");
      document.body.appendChild(status);
    }
    // Clear first so a second copy is announced again.
    status.textContent = "";
    setTimeout(function () {
      status.textContent = text;
    }, 50);
  }

  if (document.querySelectorAll && document.createElement) {
    if (document.readyState === "loading") {
      document.addEventListener("DOMContentLoaded", function () {
        enhance();
      });
    } else {
      enhance();
    }
    if (typeof window !== "undefined") {
      window.pollisCommandBlocks = enhance;
    }
  }

  function valueOf(btn) {
    if (btn.hasAttribute("data-copy")) {
      return btn.getAttribute("data-copy") || "";
    }
    var source = document.getElementById(btn.getAttribute("data-copy-from"));
    return source ? source.textContent : "";
  }

  function showCopied(btn) {
    var label = btn.getAttribute("data-copied-label");
    if (btn._copyTimer) {
      clearTimeout(btn._copyTimer);
    } else if (label) {
      btn._copyRestore = btn.textContent;
      btn.textContent = label;
    }
    btn.setAttribute("data-copied", "");
    btn._copyTimer = setTimeout(function () {
      btn.removeAttribute("data-copied");
      if (label) {
        btn.textContent = btn._copyRestore;
      }
      btn._copyTimer = null;
    }, COPIED_MS);
  }

  document.addEventListener("click", function (e) {
    var btn = e.target && e.target.closest ? e.target.closest("button[data-copy], button[data-copy-from]") : null;
    if (!btn || !navigator.clipboard) {
      return;
    }
    navigator.clipboard.writeText(valueOf(btn)).then(
      function () {
        showCopied(btn);
        announce("Copied");
      },
      function () {
        // Clipboard denied: the value is selectable on the page regardless.
      }
    );
  });
})();
