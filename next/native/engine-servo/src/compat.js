// LumiWeb compatibility layer for Servo: web APIs that sites rely on and Servo 0.9
// does not have yet, implemented on top of what it does have. Injected into every
// page (see compat.rs). Each block only fills a gap: when Servo gains the real API,
// the block does nothing, and can then be deleted.
//
// Keep every shim small, close to the spec in behaviour, and independent of the
// others. Found a missing API? Check with a LUMIWEB_USER_SCRIPT probe, add it here.
(() => {
  "use strict";
  const define = (target, name, value) => {
    if (target && !(name in target)) {
      Object.defineProperty(target, name, { value, writable: true, configurable: true });
    }
  };

  // --- requestIdleCallback (HTML) ---------------------------------------------------
  // YouTube's and React's schedulers run work in idle periods. Approximation: run
  // soon after the current task, with a 50 ms budget (the spec's maximum).
  if (!("requestIdleCallback" in window)) {
    let nextId = 1;
    const pending = new Map();
    define(window, "requestIdleCallback", function requestIdleCallback(callback, options) {
      const id = nextId++;
      const start = performance.now();
      const timeout = options && options.timeout > 0 ? options.timeout : 0;
      pending.set(id, setTimeout(() => {
        pending.delete(id);
        const began = performance.now();
        callback({
          didTimeout: timeout > 0 && began - start >= timeout,
          timeRemaining: () => Math.max(0, 50 - (performance.now() - began)),
        });
      }, 1));
      return id;
    });
    define(window, "cancelIdleCallback", function cancelIdleCallback(id) {
      clearTimeout(pending.get(id));
      pending.delete(id);
    });
  }

  // --- scheduler.postTask / scheduler.yield (Prioritized Task Scheduling) ------------
  if (!("scheduler" in window)) {
    const abortError = (signal) =>
      signal && signal.reason !== undefined ? signal.reason : new DOMException("Aborted", "AbortError");
    const scheduler = {
      postTask(callback, options = {}) {
        const { signal, delay = 0 } = options;
        return new Promise((resolve, reject) => {
          if (signal && signal.aborted) return reject(abortError(signal));
          const timer = setTimeout(() => {
            try { resolve(callback()); } catch (e) { reject(e); }
          }, Math.max(0, delay));
          if (signal) {
            signal.addEventListener("abort", () => { clearTimeout(timer); reject(abortError(signal)); }, { once: true });
          }
        });
      },
      yield() {
        return new Promise((resolve) => setTimeout(resolve, 0));
      },
    };
    define(window, "scheduler", scheduler);
  }

  // --- Element.checkVisibility (CSSOM View) ------------------------------------------
  define(Element.prototype, "checkVisibility", function checkVisibility(options = {}) {
    if (!this.isConnected) return false;
    for (let el = this; el; el = el.parentElement || (el.getRootNode() && el.getRootNode().host)) {
      const style = getComputedStyle(el);
      if (style.display === "none") return false;
      if (style.contentVisibility === "hidden" && el !== this) return false;
      if ((options.opacityProperty || options.checkOpacity) && style.opacity === "0") return false;
    }
    if (options.visibilityProperty || options.checkVisibilityCSS) {
      if (getComputedStyle(this).visibility !== "visible") return false;
    }
    return true;
  });

  // --- Element.scrollIntoViewIfNeeded (non-standard, WebKit/Blink) --------------------
  define(Element.prototype, "scrollIntoViewIfNeeded", function scrollIntoViewIfNeeded(center = true) {
    const r = this.getBoundingClientRect();
    const visible = r.top >= 0 && r.left >= 0 && r.bottom <= innerHeight && r.right <= innerWidth;
    if (!visible) this.scrollIntoView({ block: center ? "center" : "nearest", inline: "nearest" });
  });

  // --- navigator.locks (Web Locks) ----------------------------------------------------
  // One page, one thread: grant every lock at once, in request order per name.
  if (!("locks" in navigator)) {
    const queues = new Map();
    const locks = {
      request(name, optionsOrCallback, maybeCallback) {
        const callback = typeof optionsOrCallback === "function" ? optionsOrCallback : maybeCallback;
        const previous = queues.get(name) || Promise.resolve();
        const run = previous.then(() => callback({ name, mode: "exclusive" }));
        queues.set(name, run.catch(() => {}));
        return run;
      },
      query() {
        return Promise.resolve({ held: [], pending: [] });
      },
    };
    define(Navigator.prototype, "locks", locks);
  }
})();
