// LumiWeb password manager, page side: notices when a login form is sent and tells
// the browser the origin, user name and password, so it can offer to save them
// (see logins.rs; the browser decides, this script only reports).
//
// How it reports: one console message, "lumi-login:<token>\t<origin>\t<user>\t<password>".
// The token is random per browser run and is put into this source by logins.rs; the
// engine takes such messages out of the console and checks that <origin> is the
// tab's own origin. A console message cannot be stopped by the page's CSP, which
// is why this is not a request.
//
// When a form counts as "sent": its submit event, a click on its submit button,
// Enter in one of its fields, or the page being left while a password field holds
// what the user typed (sites that log in with fetch and never submit a form).
(() => {
  "use strict";
  if (location.protocol !== "https:" && location.protocol !== "http:") return;
  const TOKEN = "__LUMI_LOGIN_TOKEN__";
  // Kept now: page scripts that run later cannot redirect the report.
  const report = console.log.bind(console);
  let lastSent = "";
  let lastSentAt = 0;

  const filledPasswords = (root) =>
    Array.from(root.querySelectorAll("input[type=password]")).filter((input) => input.value.length > 0);

  // The user name belonging to a password field: the field marked autocomplete=username,
  // otherwise the last text / e-mail / phone field before the password in the same form.
  function userNameFor(password) {
    const root = password.form || document;
    const marked = root.querySelector("input[autocomplete~=username]");
    if (marked && marked.value) return marked.value;
    let found = "";
    for (const input of root.querySelectorAll("input")) {
      if (input === password) break;
      const type = (input.getAttribute("type") || "text").toLowerCase();
      if ((type === "text" || type === "email" || type === "tel") && input.value) found = input.value;
    }
    return found;
  }

  function capture(root) {
    const passwords = filledPasswords(root || document);
    if (passwords.length === 0) return;
    // Sign-up and change-password forms have several: the last one is the new password.
    const password = passwords[passwords.length - 1];
    const user = userNameFor(password).trim();
    const secret = password.value;
    if (user.includes("\t") || secret.includes("\t") || user.length > 256 || secret.length > 1024) return;
    const key = user + "\n" + secret;
    const now = Date.now();
    if (key === lastSent && now - lastSentAt < 5000) return;
    lastSent = key;
    lastSentAt = now;
    report("lumi-login:" + TOKEN + "\t" + location.origin + "\t" + user + "\t" + secret);
  }

  const formOf = (element) => (element && element.closest ? element.closest("form") : null);

  document.addEventListener("submit", (event) => capture(event.target), true);
  document.addEventListener("click", (event) => {
    const button = event.target && event.target.closest ? event.target.closest("button, input[type=submit], [role=button]") : null;
    if (!button) return;
    const form = formOf(button);
    if (form || filledPasswords(document).length > 0) capture(form || document);
  }, true);
  document.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && event.target && event.target.tagName === "INPUT") {
      capture(formOf(event.target) || document);
    }
  }, true);
  window.addEventListener("pagehide", () => capture(document), true);
})();
