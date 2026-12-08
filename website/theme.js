// The site theme (#2457): dark by default, with a Light / Dark / System picker
// at the right end of every page's nav. Include it once, in <head>, before the
// stylesheets and without defer:
//   <script src="theme.js"></script>
// It runs before first paint, so data-theme is on <html> before anything is
// drawn (no flash of the wrong theme), then adds the picker to .site-nav-inner
// once the page has parsed. No other per-page markup is needed.
//
// The choice is stored in localStorage under "pollis-theme" as light | dark |
// system; nothing stored (or storage unavailable, as in some private modes)
// means dark. System follows prefers-color-scheme and updates live through the
// media query's change event. Other scripts can listen for "pollis:themechange"
// on document (detail.theme is "light" or "dark").
(function () {
  var KEY = "pollis-theme";
  var CHOICES = ["light", "dark", "system"];
  var LABELS = { light: "Light", dark: "Dark", system: "System" };
  var META = { light: "#ffffff", dark: "#0f1117" };
  var root = document.documentElement;
  var media = window.matchMedia ? window.matchMedia("(prefers-color-scheme: light)") : null;

  function valid(value) {
    return CHOICES.indexOf(value) !== -1;
  }

  function readChoice() {
    try {
      var value = window.localStorage.getItem(KEY);
      return valid(value) ? value : "dark";
    } catch (e) {
      return "dark";
    }
  }

  function writeChoice(value) {
    try {
      window.localStorage.setItem(KEY, value);
    } catch (e) {
      // Storage unavailable: the choice holds for this page view only.
    }
  }

  var choice = readChoice();

  function resolved() {
    if (choice === "system") {
      return media && media.matches ? "light" : "dark";
    }
    return choice;
  }

  function apply() {
    var theme = resolved();
    root.setAttribute("data-theme", theme);
    var metas = document.querySelectorAll('meta[name="theme-color"]');
    for (var i = 0; i < metas.length; i++) {
      metas[i].setAttribute("content", META[theme]);
    }
    var evt;
    try {
      evt = new CustomEvent("pollis:themechange", { detail: { theme: theme } });
    } catch (e) {
      evt = null;
    }
    if (evt) {
      document.dispatchEvent(evt);
    }
  }

  apply();

  if (media) {
    var onSystemChange = function () {
      if (choice === "system") {
        apply();
      }
    };
    if (media.addEventListener) {
      media.addEventListener("change", onSystemChange);
    } else if (media.addListener) {
      media.addListener(onSystemChange);
    }
  }

  // ── Picker ──────────────────────────────────────────────────────────────
  var SVG_OPEN = '<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" ' +
    'stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">';
  var ICONS = {
    light: SVG_OPEN + '<circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41' +
      'M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41"/></svg>',
    dark: SVG_OPEN + '<path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z"/></svg>',
    system: SVG_OPEN + '<rect x="2" y="3" width="20" height="14" rx="2"/><path d="M8 21h8M12 17v4"/></svg>',
  };
  var CHECK = SVG_OPEN + '<path d="M20 6 9 17l-5-5"/></svg>';

  var button = null;
  var menu = null;
  var items = [];

  function render() {
    if (!button) {
      return;
    }
    button.innerHTML = ICONS[choice];
    button.setAttribute("aria-label", "Theme: " + LABELS[choice]);
    for (var i = 0; i < items.length; i++) {
      items[i].setAttribute("aria-checked", items[i].getAttribute("data-theme-choice") === choice ? "true" : "false");
    }
  }

  function isOpen() {
    return !!menu && !menu.hidden;
  }

  function focusItem(index) {
    var n = items.length;
    items[((index % n) + n) % n].focus();
  }

  function currentIndex() {
    return items.indexOf(document.activeElement);
  }

  function open(focusIndex) {
    menu.hidden = false;
    button.setAttribute("aria-expanded", "true");
    focusItem(focusIndex === undefined ? CHOICES.indexOf(choice) : focusIndex);
  }

  function close(returnFocus) {
    if (!isOpen()) {
      return;
    }
    menu.hidden = true;
    button.setAttribute("aria-expanded", "false");
    if (returnFocus) {
      button.focus();
    }
  }

  function choose(value) {
    choice = value;
    writeChoice(value);
    apply();
    render();
  }

  function build() {
    var host = document.querySelector(".site-nav-inner");
    if (!host || host.querySelector(".theme-picker")) {
      return;
    }
    var wrap = document.createElement("div");
    wrap.className = "theme-picker";

    button = document.createElement("button");
    button.type = "button";
    button.className = "theme-picker-button";
    button.setAttribute("aria-haspopup", "menu");
    button.setAttribute("aria-expanded", "false");
    button.setAttribute("aria-controls", "theme-picker-menu");

    menu = document.createElement("div");
    menu.className = "theme-picker-menu";
    menu.id = "theme-picker-menu";
    menu.setAttribute("role", "menu");
    menu.setAttribute("aria-label", "Theme");
    menu.hidden = true;

    for (var i = 0; i < CHOICES.length; i++) {
      var item = document.createElement("button");
      item.type = "button";
      item.className = "theme-picker-item";
      item.setAttribute("role", "menuitemradio");
      item.setAttribute("tabindex", "-1");
      item.setAttribute("data-theme-choice", CHOICES[i]);
      item.innerHTML = ICONS[CHOICES[i]] + "<span>" + LABELS[CHOICES[i]] + "</span>" +
        '<span class="theme-picker-check">' + CHECK + "</span>";
      menu.appendChild(item);
      items.push(item);
    }

    wrap.appendChild(button);
    wrap.appendChild(menu);
    host.appendChild(wrap);
    render();

    button.addEventListener("click", function () {
      if (isOpen()) {
        close(false);
      } else {
        open();
      }
    });

    button.addEventListener("keydown", function (e) {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        open(e.key === "ArrowUp" ? items.length - 1 : 0);
      }
    });

    menu.addEventListener("click", function (e) {
      var item = e.target.closest ? e.target.closest(".theme-picker-item") : null;
      if (item) {
        choose(item.getAttribute("data-theme-choice"));
        close(true);
      }
    });

    menu.addEventListener("keydown", function (e) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        focusItem(currentIndex() + 1);
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        focusItem(currentIndex() - 1);
      } else if (e.key === "Home") {
        e.preventDefault();
        focusItem(0);
      } else if (e.key === "End") {
        e.preventDefault();
        focusItem(items.length - 1);
      } else if (e.key === "Escape") {
        e.preventDefault();
        close(true);
      } else if (e.key === "Tab") {
        close(false);
      }
    });

    document.addEventListener("click", function (e) {
      if (isOpen() && !wrap.contains(e.target)) {
        close(false);
      }
    });
  }

  // Another tab changed the theme: follow it.
  window.addEventListener("storage", function (e) {
    if (e.key === KEY) {
      choice = valid(e.newValue) ? e.newValue : "dark";
      apply();
      render();
    }
  });

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", function () {
      // The theme-color meta may come after this script in <head>.
      apply();
      build();
    });
  } else {
    build();
  }
})();
