// content_api.js — the `browser` / `chrome` objects extension code sees on pages
// (content scripts) and on its own moz-extension:// pages.
//
// Part of the script content.rs generates for each extension; `EXT` is defined
// there. Calls that need the browser go to the extension's own URL,
// moz-extension://<uuid>/__lumiweb/api?call=…&args=…, which the engine answers
// (see Registry::api in lib.rs).
//
// Supported: runtime (id, getURL, getManifest, info; messaging is accepted but has
// no background script to reach yet), i18n, storage.local/sync/session with
// onChanged (changes made on the same page). `chrome.*` is the same API with
// callbacks instead of promises.

function lumiwebMakeApi(EXT) {
    const call = (name, args) =>
        fetch(EXT.base + '__lumiweb/api?call=' + encodeURIComponent(name) +
              '&args=' + encodeURIComponent(JSON.stringify(args === undefined ? null : args)))
            .then(response => response.json())
            .then(reply => {
                if ('error' in reply) throw new Error(reply.error);
                return reply.ok;
            });

    const event = () => {
        const listeners = new Set();
        return {
            addListener: f => { listeners.add(f); },
            removeListener: f => { listeners.delete(f); },
            hasListener: f => listeners.has(f),
            hasListeners: () => listeners.size > 0,
            fire: (...args) => listeners.forEach(f => {
                try { f(...args); } catch (e) { console.error(e); }
            }),
        };
    };

    const storageChanged = event();
    const area = name => {
        const changed = changes => {
            if (changes && Object.keys(changes).length) storageChanged.fire(changes, name);
        };
        return {
            get: keys => call('storage.get', { area: name, keys: keys === undefined ? null : keys }),
            set: items => call('storage.set', { area: name, items }).then(changed),
            remove: keys => call('storage.remove', { area: name, keys }).then(changed),
            clear: () => call('storage.clear', { area: name }).then(changed),
            getBytesInUse: () => Promise.resolve(0),
            onChanged: event(),
        };
    };

    // Same rules as i18n.rs: $name$ placeholders, $1…$9, $$.
    const getMessage = (name, substitutions) => {
        const entry = EXT.messages[String(name).toLowerCase()];
        if (!entry) return '';
        const subs = substitutions === undefined ? []
            : Array.isArray(substitutions) ? substitutions.map(String) : [String(substitutions)];
        const numbers = text => String(text).replace(/\$(\$|[1-9])/g,
            (_, d) => d === '$' ? '$' : (subs[d - 1] !== undefined ? subs[d - 1] : ''));
        const placeholders = {};
        for (const [key, value] of Object.entries(entry.placeholders || {})) {
            placeholders[key.toLowerCase()] = numbers((value && value.content) || '');
        }
        const message = String(entry.message || '').replace(/\$([A-Za-z0-9_@]+)\$/g,
            (whole, key) => key.toLowerCase() in placeholders ? placeholders[key.toLowerCase()] : whole);
        return numbers(message);
    };

    const getURL = path => EXT.base + String(path).replace(/^\//, '');
    const port = () => ({
        name: '', sender: undefined, error: null,
        postMessage: () => {}, disconnect: () => {},
        onMessage: event(), onDisconnect: event(),
    });

    const browser = {
        runtime: {
            id: EXT.id,
            getURL,
            getManifest: () => EXT.manifest,
            // No background script runs yet, so there is nobody to answer.
            sendMessage: () => Promise.resolve(undefined),
            connect: () => port(),
            onMessage: event(),
            onConnect: event(),
            onInstalled: event(),
            onStartup: event(),
            lastError: null,
            getPlatformInfo: () => Promise.resolve({ os: 'linux', arch: 'x86-64' }),
            getBrowserInfo: () => Promise.resolve({ name: 'LumiWeb', vendor: 'LumiWeb', version: '0.1', buildID: '0' }),
            openOptionsPage: () => Promise.resolve(),
        },
        extension: {
            getURL,
            inIncognitoContext: false,
        },
        i18n: {
            getMessage,
            getUILanguage: () => EXT.language,
            getAcceptLanguages: () => Promise.resolve(navigator.languages || [EXT.language]),
            detectLanguage: () => Promise.resolve({ isReliable: false, languages: [] }),
        },
        storage: {
            local: area('local'),
            sync: area('sync'),
            session: area('session'),
            managed: { get: () => Promise.resolve({}), onChanged: event() },
            onChanged: storageChanged,
        },
    };

    // chrome.* : the same functions, but a function as the last argument receives the
    // result (and runtime.lastError is set while it runs if the call failed).
    const chrome = {};
    const callbackify = (source, target) => {
        for (const [key, value] of Object.entries(source)) {
            if (typeof value === 'function') {
                target[key] = (...args) => {
                    const callback = typeof args[args.length - 1] === 'function' ? args.pop() : null;
                    const result = value(...args);
                    if (!callback || !(result instanceof Promise)) return result;
                    result.then(
                        r => callback(r),
                        e => {
                            chrome.runtime.lastError = { message: String(e && e.message || e) };
                            try { callback(); } finally { chrome.runtime.lastError = null; }
                        });
                };
            } else if (value && typeof value === 'object' && !('addListener' in value) && !Array.isArray(value)) {
                target[key] = {};
                callbackify(value, target[key]);
            } else {
                target[key] = value;
            }
        }
    };
    callbackify(browser, chrome);
    return { browser, chrome };
}
