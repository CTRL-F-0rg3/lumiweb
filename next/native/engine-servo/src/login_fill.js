// LumiWeb password manager: fills a saved login into the page (logins.rs puts the
// values in, already escaped as JavaScript strings). Self-contained on purpose: it
// uses nothing the page could have replaced except the DOM itself, and fills only
// if the page is still on the origin the login was saved for.
// With an empty user name it fills a new password instead (a generated one): every
// empty password field of the form, so "repeat password" gets it too.
// Returns "ok", "origin" (the page moved elsewhere) or "none" (no password field).
(() => {
  "use strict";
  const ORIGIN = __ORIGIN__;
  const USER = __USER__;
  const PASSWORD = __PASSWORD__;
  if (location.origin !== ORIGIN) return "origin";

  const visible = (input) => !input.disabled && !input.readOnly && input.getClientRects().length > 0;
  const passwords = Array.from(document.querySelectorAll("input[type=password]")).filter(visible);
  if (passwords.length === 0) return "none";
  const password = passwords[0];

  // Through the prototype's setter, so frameworks that watch `value` (React) see it.
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
  function put(input, value) {
    setter.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new Event("change", { bubbles: true }));
  }

  if (USER.length === 0) {
    const root = password.form || document;
    const empty = Array.from(root.querySelectorAll("input[type=password]")).filter((input) => visible(input) && !input.value);
    for (const input of empty.length > 0 ? empty : [password]) put(input, PASSWORD);
    return "ok";
  }
  {
    const root = password.form || document;
    let user = root.querySelector("input[autocomplete~=username]");
    if (!user || !visible(user)) {
      user = null;
      for (const input of root.querySelectorAll("input")) {
        if (input === password) break;
        const type = (input.getAttribute("type") || "text").toLowerCase();
        if ((type === "text" || type === "email" || type === "tel") && visible(input)) user = input;
      }
    }
    if (user) put(user, USER);
  }
  put(password, PASSWORD);
  return "ok";
})()
