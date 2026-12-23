/*
 * lumi_engine.h — the contract between the LumiWeb UI (xore) and a web engine.
 *
 * Every engine backend (engine-servo, engine-gecko, engine-stub) is a shared library
 * exporting exactly these functions. The UI links against one of them, chosen at
 * build time (next/build.sh --engine=servo|gecko|stub), and never knows which.
 *
 * Rules (the same as lumigfx, because xore is on the other side):
 *   - only 32/64-bit integers, float, double and pointers-as-uintptr_t cross the
 *     boundary (xore does not sign-extend 8/16-bit values);
 *   - strings go IN as (pointer, length) and need not be NUL-terminated;
 *   - strings come OUT as NUL-terminated UTF-8, valid until the next call that
 *     returns a string — the caller copies them;
 *   - views are uint32_t handles, 0 = none / error (see lw_engine_last_error);
 *   - the engine never calls the UI back, except through the `wake` function given to
 *     lw_engine_init, which it may call from ANY thread to say "call lw_engine_spin
 *     soon". Everything else happens on the UI thread.
 *   - sizes and coordinates are PHYSICAL pixels, relative to the view's top-left.
 *
 * Version: LW_ENGINE_ABI_VERSION. Only append to this file; changing an existing
 * signature or number means bumping the version.
 */
#ifndef LUMI_ENGINE_H
#define LUMI_ENGINE_H

#include <stddef.h>
#include <stdint.h>

#define LW_ENGINE_ABI_VERSION 4

/* ---- lifecycle ------------------------------------------------------------------ */

/* Starts the engine. `wake` is the address of a `void (*)(void)` (lumigfx's lg_wake).
 * `profile_dir` is where cookies, cache and storage live.
 * Returns LW_ENGINE_ABI_VERSION, or 0 on failure. */
uint32_t lw_engine_init(uintptr_t wake, const uint8_t *profile_dir, size_t profile_dir_len);

/* Does pending engine work. Call after a wake and once per UI frame. */
void lw_engine_spin(void);

void lw_engine_shutdown(void);

/* "servo", "gecko" or "stub". */
const char *lw_engine_name(void);

const char *lw_engine_last_error(void);

/* Colour scheme for all views, current and future. */
#define LW_COLOR_SCHEME_SITE        0  /* light; pages look as their authors made them */
#define LW_COLOR_SCHEME_DARK        1  /* prefers-color-scheme: dark (pages that support it) */
#define LW_COLOR_SCHEME_FORCE_DARK  2  /* DARK, and light pages without a dark mode are darkened */
void lw_engine_set_color_scheme(uint32_t scheme);

/* ---- views (one per tab) -------------------------------------------------------- */

/* Creates an empty view. `scale` = device pixels per CSS pixel. */
uint32_t lw_view_create(uint32_t width, uint32_t height, float scale);
void lw_view_destroy(uint32_t view);

void lw_view_load(uint32_t view, const uint8_t *url, size_t url_len);
void lw_view_reload(uint32_t view);
void lw_view_stop(uint32_t view);
void lw_view_go_back(uint32_t view);
void lw_view_go_forward(uint32_t view);

void lw_view_resize(uint32_t view, uint32_t width, uint32_t height, float scale);
/* Hidden views are throttled and not painted. */
void lw_view_set_visible(uint32_t view, uint32_t visible);
void lw_view_set_focused(uint32_t view, uint32_t focused);
/* 1.0 = 100 %. */
void lw_view_set_zoom(uint32_t view, float zoom);

/* Runs a script in the page's main frame; the result is ignored. */
void lw_view_run_script(uint32_t view, const uint8_t *script, size_t script_len);

/* Evaluates a script in the page's main frame and reports its value as a
 * LW_EVENT_SCRIPT_RESULT event whose `value` is the id returned here.
 * Returns 0 if the engine cannot evaluate scripts (the event never comes). */
uint32_t lw_view_eval(uint32_t view, const uint8_t *script, size_t script_len);

/* ---- input ---------------------------------------------------------------------- */

/* Buttons: 1 left, 2 right, 3 middle, 4 back, 5 forward (same as lumigfx). */
void lw_view_mouse_move(uint32_t view, float x, float y);
void lw_view_mouse_button(uint32_t view, int32_t button, uint32_t pressed, float x, float y);
void lw_view_mouse_leave(uint32_t view);
/* Pixels, with lumigfx's sign: positive dy = wheel turned away from the user (towards
 * the top of the page). */
void lw_view_wheel(uint32_t view, float dx, float dy, float x, float y);
/* `key` and `mods` use lumigfx's numbers (lg_event_key / lg_event_mods);
 * `codepoint` is the character for character keys. */
void lw_view_key(uint32_t view, int32_t key, uint32_t codepoint, uint32_t mods, uint32_t pressed);
/* Typed or IME-committed text. */
void lw_view_text(uint32_t view, const uint8_t *text, size_t text_len);

/* ---- painting ------------------------------------------------------------------- */

/* Renders the view if it changed. Returns 1 when new pixels are ready. Call it on
 * LW_EVENT_FRAME_READY: it only starts the GPU and returns at once. */
uint32_t lw_view_paint(uint32_t view);
/* The last painted frame: premultiplied RGBA8, `stride` bytes per row. Valid until
 * the next lw_view_pixels / lw_view_resize / lw_view_destroy of this view. Engines
 * may read the frame back from the GPU here, so call it when about to show it (the
 * later after lw_view_paint, the less it waits), once per shown frame. */
uintptr_t lw_view_pixels(uint32_t view);
uint32_t lw_view_pixels_width(uint32_t view);
uint32_t lw_view_pixels_height(uint32_t view);
uint32_t lw_view_pixels_stride(uint32_t view);

/* Favicon in the same format (0 if the page has none). */
uintptr_t lw_view_favicon_pixels(uint32_t view);
uint32_t lw_view_favicon_width(uint32_t view);
uint32_t lw_view_favicon_height(uint32_t view);

/* ---- state ---------------------------------------------------------------------- */

const char *lw_view_url(uint32_t view);
const char *lw_view_title(uint32_t view);
uint32_t lw_view_can_go_back(uint32_t view);
uint32_t lw_view_can_go_forward(uint32_t view);

/* ---- events --------------------------------------------------------------------- */

#define LW_EVENT_NONE 0
#define LW_EVENT_FRAME_READY 1       /* call lw_view_paint */
#define LW_EVENT_URL_CHANGED 2       /* text = new URL */
#define LW_EVENT_TITLE_CHANGED 3     /* text = new title */
#define LW_EVENT_LOAD_STARTED 4
#define LW_EVENT_LOAD_PROGRESS 5     /* value = 0..1 (engines without real progress send steps) */
#define LW_EVENT_LOAD_FINISHED 6
#define LW_EVENT_FAVICON_CHANGED 7
#define LW_EVENT_HISTORY_CHANGED 8   /* see lw_view_can_go_back/forward */
#define LW_EVENT_CURSOR_CHANGED 9    /* value = lumigfx cursor number */
#define LW_EVENT_VIEW_OPENED 10      /* the page opened a window (window.open, target=_blank):
                                       the engine already created it; event view = the NEW
                                       view, text = its URL. Show it as a new tab. */
#define LW_EVENT_CLOSE_REQUESTED 11  /* window.close() */
#define LW_EVENT_CRASHED 12          /* text = reason */
#define LW_EVENT_STATUS_TEXT 13      /* text = link under the mouse ("" = none) */
#define LW_EVENT_SCRIPT_RESULT 14    /* value = id from lw_view_eval; text = the result: strings
                                      * as they are, numbers and booleans as text, anything
                                      * else (or an exception) "" — return JSON for structures */
#define LW_EVENT_PERMISSION_REQUEST 15  /* the page asks for a permission the site has no
                                      * setting for: text = "<key>\t<domain>" (key as in
                                      * lw_engine_set_site_setting), value = request id;
                                      * answer with lw_view_permission_reply */
#define LW_EVENT_DOWNLOAD_REQUESTED 16  /* a navigation to a file to save, not show:
                                      * text = its URL (the engine did not navigate) */
#define LW_EVENT_BLOCKED_COUNT 17    /* value = requests blocked on the current page so far */
#define LW_EVENT_LOGIN_SUBMITTED 18  /* (ABI 3) the user sent a login form on the view's own
                                      * origin: text = "<origin>\t<user>\t<password>" (the
                                      * password may itself hold tabs; split twice). Offer to
                                      * save it; never log it. */

/* Takes the next event; returns its kind (0 = no more). */
int32_t lw_event_next(void);
uint32_t lw_event_view(void);
const char *lw_event_text(void);
float lw_event_value(void);

/* ---- per-site settings (appended in ABI 1) ---------------------------------------- */

/* Values. A site without a setting gets the engine's default for that key. */
#define LW_SITE_DEFAULT 0
#define LW_SITE_ALLOW   1
#define LW_SITE_BLOCK   2
#define LW_SITE_ASK     3      /* permissions: send LW_EVENT_PERMISSION_REQUEST */

/* Sets `key` for `domain` and its subdomains ("" = every site without its own).
 * Keys: "js", "blocker" (BLOCK = the built-in ad blocker is off for the site),
 * "canvas" (reading canvas pixels), "clipboard" (navigator.clipboard), "webrtc",
 * "camera", "microphone", "geolocation", "notifications". Unknown keys are ignored. */
void lw_engine_set_site_setting(const uint8_t *domain, size_t domain_len,
                                const uint8_t *key, size_t key_len, int32_t value);

/* Answers LW_EVENT_PERMISSION_REQUEST `request` (allow 1 / deny 0). */
void lw_view_permission_reply(uint32_t view, uint32_t request, uint32_t allow);

/* Requests blocked on the view's current page. */
uint32_t lw_view_blocked_count(uint32_t view);

/* ---- site data (appended in ABI 2) -------------------------------------------------- */

/* Kinds of data, as bits. */
#define LW_DATA_COOKIES 1
#define LW_DATA_LOCAL   2      /* localStorage */
#define LW_DATA_SESSION 4      /* sessionStorage */

/* Sites (registrable domains, e.g. "onet.pl") that keep data: one "site\ttypes"
 * line each, types as LW_DATA_* bits. Valid until the next call. */
const char *lw_engine_site_data(void);

/* Removes the given kinds of data of a site. */
void lw_engine_clear_site_data(const uint8_t *site, size_t len, uint32_t types);

/* Cookies of a site (set on the domain or on "www."): one line each,
 * "name\tdomain\tpath\texpires\tflags\tvalue"; expires = Unix seconds, 0 for
 * a session cookie; flags 1 = Secure, 2 = HttpOnly; value cut to 80 bytes. */
const char *lw_engine_cookies(const uint8_t *site, size_t len);

/* Makes every cookie of a site that would outlive `max_seconds` from now expire
 * then. Returns how many were shortened. */
uint32_t lw_engine_limit_cookies(const uint8_t *site, size_t len, int64_t max_seconds);

/* ---- password manager (appended in ABI 3) ------------------------------------------ */

/* Fills a saved login into the view's page: the user name into the field before the
 * first visible password field (or the one marked autocomplete=username), the password
 * into that field. Runs only if the page is still on the origin it has now. Returns an
 * eval id as lw_view_eval does (result "ok", "origin" or "none"), 0 if nothing ran.
 * Saving and encrypting logins is the browser's job (lumicore), not the engine's. */
uint32_t lw_view_fill_login(uint32_t view, const uint8_t *user, size_t user_len,
                            const uint8_t *password, size_t password_len);

/* ---- page appearance (appended in ABI 4) ------------------------------------------- */

/* Fonts web pages get when they ask for a generic family (or none): family names
 * as fontconfig knows them, "" = the system's choice; `size` = the default text
 * size in CSS px (0 = 16). Applies to pages loaded or reloaded afterwards. */
void lw_engine_set_page_fonts(const uint8_t *sans, size_t sans_len,
                              const uint8_t *serif, size_t serif_len,
                              const uint8_t *mono, size_t mono_len, uint32_t size);

/* ---- extensions (appended in ABI 4) -------------------------------------------------- */

#define LW_EVENT_VIEW_ACTIVATE       19  /* an extension asks to show tab `view` */
#define LW_EVENT_EXTENSIONS_CHANGED  20  /* toolbar buttons changed: ask lw_engine_extension_buttons again */
#define LW_EVENT_NOTIFY              21  /* an extension's notification: text = "title\tmessage" */

/* Loads the extensions folder (<profile>/extensions) again: starts new or switched-on
 * extensions, stops removed or switched-off ones. Installing is the browser's job. */
void lw_engine_reload_extensions(void);

/* Toolbar buttons of extensions for tab `view`, one line each:
 * "uuid\tname\ttitle\ticon file\tbadge text\tbadge colour 0xRRGGBBAA\tpopup URL"
 * (icon file: a path on disk, "" = none; popup URL "" = the button has no popup).
 * Valid until the next call that returns a string. */
const char *lw_engine_extension_buttons(uint32_t view);

/* A button without a popup was clicked while tab `view` was shown (action.onClicked).
 * A button with a popup: the browser opens the popup URL in a view of its own. */
void lw_engine_extension_click(const uint8_t *uuid, size_t len, uint32_t view);

/* moz-extension:// URL of the options page of the extension with id `id` (its
 * manifest id or folder name), "" if it has none or is not running. */
const char *lw_engine_extension_options_url(const uint8_t *id, size_t len);

/* Keyboard commands of extensions (manifest "commands"), one line each:
 * "uuid\tcommand name\tsuggested shortcut (\"Ctrl+Shift+Y\", \"\" = none)\tdescription".
 * "_execute_action" (and _execute_browser_action) means: open the button's popup,
 * which the browser does itself. Valid until the next call that returns a string. */
const char *lw_engine_extension_commands(void);

/* The user pressed the shortcut of command `name` while tab `view` was shown
 * (commands.onCommand in the extension). */
void lw_engine_extension_command(const uint8_t *uuid, size_t uuid_len, const uint8_t *name, size_t name_len, uint32_t view);

#endif
