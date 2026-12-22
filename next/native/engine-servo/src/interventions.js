// LumiWeb site interventions: small, site-specific fixes for pages that break in
// Servo for reasons that are not a missing standard API (those go in compat.js).
// The idea and the name come from Firefox's "Web Compatibility Interventions".
//
// Rules:
//  - each block checks the host first and does nothing elsewhere,
//  - say what breaks, why, and how to tell when the fix is no longer needed,
//  - prefer calling the site's own code over imitating it.
(() => {
  "use strict";
  const host = location.hostname;
  const on = (...domains) => domains.some((d) => host === d || host.endsWith("." + d));

  // --- YouTube: search results stay hidden ------------------------------------------
  // ytd-search hides its results (data.hideContents) until the ad system answers
  // the search with a "show search contents" command. That ad code waits on the
  // video player, which cannot start in Servo (no Media Source Extensions), so the
  // results never appear. Once the results data is there, show it ourselves, through
  // ytd-search's own command handler.
  // Not needed any more when: search results appear with this block removed.
  if (on("youtube.com")) {
    const SHOW_AFTER_MS = 400;
    const seen = new WeakMap();
    setInterval(() => {
      for (const search of document.querySelectorAll("ytd-search")) {
        const results = search.querySelector("ytd-two-column-search-results-renderer");
        if (!results || !results.hidden || !search.data || !search.data.contents) {
          seen.delete(search);
          continue;
        }
        const since = seen.get(search);
        if (since === undefined) {
          seen.set(search, performance.now());
        } else if (performance.now() - since > SHOW_AFTER_MS) {
          if (typeof search.onYtShowSearchContentsCommand === "function") {
            search.onYtShowSearchContentsCommand();
          } else {
            results.hidden = false;
          }
          seen.delete(search);
        }
      }
    }, 200);
  }
})();
