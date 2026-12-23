// content_api.js — the `browser` / `chrome` objects extension code sees: on pages
// (content scripts) and on the extension's own pages (background, popup, options).
//
// Part of the script content.rs generates for each extension; `EXT` is defined
// there. Calls that need the browser go to the extension's own URL,
// moz-extension://<uuid>/__lumiweb/api?call=…&args=…, which the engine answers
// (lib.rs: Host::respond). Every call carries `ctx`: where it comes from.
//
// Receiving (runtime.onMessage, onConnect, ports, API events) uses an inbox in
// the engine (hub.rs): once something listens, the page keeps one `hub.poll`
// request open and handles what it returns.
//
// Supported: runtime (messaging, ports, onInstalled/onStartup, getURL,
// getManifest, openOptionsPage), i18n, storage.local/sync/session with onChanged,
// tabs (query, get, create, update, remove, reload, sendMessage, connect,
// executeScript, insertCSS, events), windows (one window), scripting,
// action/browserAction (badge, title, icon, popup, onClicked), alarms,
// notifications (shown as the browser's toast), permissions (granted at install).
// Other namespaces exist with listeners that never fire, so extensions start.
// `chrome.*` is the same API with callbacks instead of promises.

function lumiwebMakeApi(EXT) {
    // Taken at document start, before page scripts can replace them.
    const fetchFn = window.fetch.bind(window);
    const isPage = location.protocol === 'moz-extension:';
    const isBackground = isPage && (location.pathname === '/__lumiweb/background.html' ||
        (EXT.manifest.background && EXT.manifest.background.page &&
         location.pathname === '/' + String(EXT.manifest.background.page).replace(/^\//, '')));
    // Frame ids as in Firefox: 0 for the top document, a number of its own for each
    // frame, the same for every extension in that frame (kept on the window).
    const FRAME_KEY = Symbol.for('lumiweb.frameId');
    if (window[FRAME_KEY] === undefined) {
        Object.defineProperty(window, FRAME_KEY, {
            value: window.top === window ? 0 : 1 + Math.floor(Math.random() * 0x7ffffffe),
        });
    }
    const frameId = window[FRAME_KEY];
    const ctx = () => ({ page: isPage, url: location.href, frame: frameId });

    const call = (name, args) => {
        const payload = Object.assign({}, args === undefined || args === null ? {} : args, { ctx: ctx() });
        return fetchFn(EXT.base + '__lumiweb/api?call=' + encodeURIComponent(name) +
                       '&args=' + encodeURIComponent(JSON.stringify(payload)))
            .then(response => response.json())
            .then(reply => {
                if ('error' in reply) throw new Error(reply.error);
                return reply.ok;
            });
    };

    const event = onFirstListener => {
        const listeners = new Set();
        return {
            addListener: f => { listeners.add(f); if (onFirstListener) onFirstListener(); },
            removeListener: f => { listeners.delete(f); },
            hasListener: f => listeners.has(f),
            hasListeners: () => listeners.size > 0,
            fire: (...args) => {
                const results = [];
                listeners.forEach(f => {
                    try { results.push(f(...args)); } catch (e) { console.error(e); }
                });
                return results;
            },
            listeners,
        };
    };

    // --- receiving ------------------------------------------------------------------
    let inbox = null;           // a promise of the inbox id
    const ports = new Map();    // port id -> port object
    const receive = () => {
        if (!inbox) {
            inbox = call('hub.open').then(id => { poll(id); return id; });
        }
        return inbox;
    };
    const poll = id => {
        call('hub.poll', { inbox: id }).then(batch => {
            if (batch === null) { inbox = null; receive(); return; }   // the engine forgot it
            for (const item of batch) handle(item);
            poll(id);
        }, () => setTimeout(() => poll(id), 1000));
    };
    const handle = item => {
        if (item.type === 'message') {
            answer(item);
        } else if (item.type === 'connect') {
            const port = makePort(Promise.resolve(item.port), item.name, item.sender);
            ports.set(item.port, port);
            runtime.onConnect.fire(port);
        } else if (item.type === 'port') {
            const port = ports.get(item.port);
            if (port) port.onMessage.fire(item.message, port);
        } else if (item.type === 'disconnect') {
            const port = ports.get(item.port);
            if (port) { ports.delete(item.port); port.onDisconnect.fire(port); }
        } else if (item.type === 'event') {
            const [space, name] = item.name.split('.');
            const target = browser[space] && browser[space][name];
            if (target && target.fire) target.fire(...(item.args || []));
        }
    };
    // runtime.onMessage: a listener answers by returning a promise, or by calling
    // sendResponse (at once, or later if it returned true).
    const answer = item => {
        let done = false;
        const reply = (answered, response) => {
            if (done) return;
            done = true;
            call('hub.reply', { id: item.id, answered, response: response === undefined ? null : response });
        };
        const sendResponse = response => reply(true, response);
        let waiting = false;
        for (const result of runtime.onMessage.fire(item.message, item.sender, sendResponse)) {
            if (result instanceof Promise) {
                waiting = true;
                result.then(r => reply(true, r), e => reply(true, { __lumiwebError: String(e && e.message || e) }));
            } else if (result === true) {
                waiting = true;
            }
        }
        if (!waiting) reply(false);
    };

    const makePort = (idPromise, name, sender) => {
        const port = {
            name: name || '', sender, error: null,
            onMessage: event(), onDisconnect: event(),
            postMessage: message => {
                idPromise.then(id => receive().then(me => call('port.post', { port: id, inbox: me, message })));
            },
            disconnect: () => {
                idPromise.then(id => { ports.delete(id); receive().then(me => call('port.disconnect', { port: id, inbox: me })); });
            },
        };
        return port;
    };
    const connect = (callName, args) => {
        const idPromise = receive().then(me => call(callName, Object.assign({ inbox: me }, args)));
        const port = makePort(idPromise, args.name, undefined);
        idPromise.then(id => ports.set(id, port), e => {
            port.error = { message: String(e.message || e) };
            setTimeout(() => port.onDisconnect.fire(port), 0);
        });
        return port;
    };
    const sendMessage = (callName, args) =>
        (inbox || Promise.resolve(0)).then(me => call(callName, Object.assign({ inbox: me }, args)))
            .then(reply => {
                const r = reply && reply.response;
                if (r && r.__lumiwebError) throw new Error(r.__lumiwebError);
                return r;
            });

    // --- storage --------------------------------------------------------------------
    const storageChanged = event();
    const area = name => {
        const areaChanged = event();
        const changed = changes => {
            if (changes && Object.keys(changes).length) {
                storageChanged.fire(changes, name);
                areaChanged.fire(changes);
            }
        };
        return {
            get: keys => call('storage.get', { area: name, keys: keys === undefined ? null : keys }),
            set: items => call('storage.set', { area: name, items }).then(changed),
            remove: keys => call('storage.remove', { area: name, keys }).then(changed),
            clear: () => call('storage.clear', { area: name }).then(changed),
            getBytesInUse: () => Promise.resolve(0),
            setAccessLevel: () => Promise.resolve(),
            onChanged: areaChanged,
        };
    };

    // --- i18n -----------------------------------------------------------------------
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
    // Relative URLs in tabs.create / windows.create are the extension's files.
    const absolute = url => url === undefined ? undefined : new URL(url, isPage ? location.href : EXT.base).href;

    // --- namespaces -----------------------------------------------------------------
    const runtime = {
        id: EXT.id,
        getURL,
        getManifest: () => EXT.manifest,
        // The frame id of a window or <iframe> (-1 when it cannot be told: another origin).
        getFrameId: target => {
            try {
                const win = target && target.contentWindow ? target.contentWindow : target;
                return win && win[FRAME_KEY] !== undefined ? win[FRAME_KEY] : -1;
            } catch (e) {
                return -1;
            }
        },
        sendMessage: (...args) => {
            // sendMessage([extensionId,] message [, options])
            const message = args.length >= 2 && typeof args[0] === 'string' && args[0] === EXT.id ? args[1] : args[0];
            return sendMessage('runtime.sendMessage', { message });
        },
        connect: (...args) => {
            const info = args.find(a => a && typeof a === 'object') || {};
            return connect('runtime.connect', { name: info.name || '' });
        },
        onMessage: event(receive),
        onConnect: event(receive),
        onInstalled: event(),
        onStartup: event(),
        onSuspend: event(),
        onUpdateAvailable: event(),
        onMessageExternal: event(),
        onConnectExternal: event(),
        lastError: null,
        getPlatformInfo: () => Promise.resolve({ os: 'linux', arch: 'x86-64', nacl_arch: 'x86-64' }),
        getBrowserInfo: () => Promise.resolve({ name: 'LumiWeb', vendor: 'LumiWeb', version: '128.0', buildID: '0' }),
        openOptionsPage: () => call('runtime.openOptionsPage'),
        getBackgroundPage: () => Promise.reject(new Error('getBackgroundPage is not supported in LumiWeb')),
        setUninstallURL: () => Promise.resolve(),
        reload: () => location.reload(),
        requestUpdateCheck: () => Promise.resolve({ status: 'no_update' }),
    };

    const tabs = {
        TAB_ID_NONE: -1,
        query: info => call('tabs.query', { info: info || {} }),
        get: tabId => call('tabs.get', { tabId }),
        getCurrent: () => call('tabs.getCurrent'),
        create: props => call('tabs.create', { props: Object.assign({}, props, { url: absolute((props || {}).url) }) }),
        update: (a, b) => {
            const tabId = typeof a === 'number' ? a : undefined;
            const props = (typeof a === 'number' ? b : a) || {};
            return call('tabs.update', { tabId, props: Object.assign({}, props, { url: absolute(props.url) }) });
        },
        remove: ids => call('tabs.remove', { tabIds: Array.isArray(ids) ? ids : [ids] }),
        reload: (a) => call('tabs.reload', { tabId: typeof a === 'number' ? a : undefined }),
        duplicate: tabId => call('tabs.duplicate', { tabId }),
        sendMessage: (tabId, message, options) =>
            sendMessage('tabs.sendMessage', { tabId, frameId: options && options.frameId, message }),
        connect: (tabId, info) => connect('tabs.connect', { tabId, name: (info && info.name) || '', frameId: info && info.frameId }),
        executeScript: (a, b) => {
            const tabId = typeof a === 'number' ? a : undefined;
            const details = (typeof a === 'number' ? b : a) || {};
            return call('tabs.executeScript', { tabId, code: details.code, file: details.file, allFrames: !!details.allFrames });
        },
        insertCSS: (a, b) => {
            const tabId = typeof a === 'number' ? a : undefined;
            const details = (typeof a === 'number' ? b : a) || {};
            return call('tabs.insertCSS', { tabId, code: details.code, file: details.file });
        },
        removeCSS: () => Promise.resolve(),
        getZoom: () => Promise.resolve(1),
        setZoom: () => Promise.resolve(),
        detectLanguage: () => Promise.resolve('und'),
        onCreated: event(receive),
        onUpdated: event(receive),
        onActivated: event(receive),
        onRemoved: event(receive),
        onReplaced: event(),
        onAttached: event(),
        onDetached: event(),
        onMoved: event(),
        onHighlighted: event(),
        onZoomChange: event(),
    };

    const theWindow = { id: 1, focused: true, top: 0, left: 0, incognito: false, type: 'normal', state: 'normal', alwaysOnTop: false };
    const windows = {
        WINDOW_ID_NONE: -1,
        WINDOW_ID_CURRENT: -2,
        get: () => Promise.resolve(theWindow),
        getCurrent: () => Promise.resolve(theWindow),
        getLastFocused: () => Promise.resolve(theWindow),
        getAll: () => Promise.resolve([theWindow]),
        create: data => {
            const url = data && (Array.isArray(data.url) ? data.url[0] : data.url);
            return tabs.create({ url }).then(() => theWindow);
        },
        update: () => Promise.resolve(theWindow),
        remove: () => Promise.resolve(),
        onCreated: event(), onRemoved: event(), onFocusChanged: event(),
    };

    const scripting = {
        executeScript: injection => {
            const target = injection.target || {};
            const code = injection.func
                ? '(' + injection.func.toString() + ').apply(null, ' + JSON.stringify(injection.args || []) + ')'
                : undefined;
            return call('scripting.executeScript', { tabId: target.tabId, code, files: injection.files || [] })
                .then(results => (results || []).map(result => ({ frameId: 0, result })));
        },
        insertCSS: injection => call('scripting.insertCSS', {
            tabId: (injection.target || {}).tabId, code: injection.css, files: injection.files || [],
        }),
        removeCSS: () => Promise.resolve(),
        registerContentScripts: () => Promise.resolve(),
        unregisterContentScripts: () => Promise.resolve(),
        getRegisteredContentScripts: () => Promise.resolve([]),
    };

    const action = {
        setBadgeText: d => call('action.setBadgeText', d || {}),
        getBadgeText: d => call('action.getBadgeText', d || {}),
        setBadgeBackgroundColor: d => call('action.setBadgeBackgroundColor', d || {}),
        getBadgeBackgroundColor: () => Promise.resolve([0, 0, 0, 0]),
        setBadgeTextColor: () => Promise.resolve(),
        setTitle: d => call('action.setTitle', d || {}),
        getTitle: d => call('action.getTitle', d || {}),
        setIcon: d => {
            // Image data cannot travel; a path can.
            const path = d && d.path;
            if (!path) return Promise.resolve();
            const one = typeof path === 'string' ? path : path[Object.keys(path).sort((a, b) => a - b).pop()];
            return call('action.setIcon', { tabId: d.tabId, path: getURL(String(one).replace(EXT.base, '')) });
        },
        setPopup: d => call('action.setPopup', d || {}),
        getPopup: d => call('action.getPopup', d || {}),
        enable: () => Promise.resolve(),
        disable: () => Promise.resolve(),
        isEnabled: () => Promise.resolve(true),
        openPopup: () => Promise.resolve(),
        getUserSettings: () => Promise.resolve({ isOnToolbar: true }),
        onClicked: event(receive),
    };

    // Alarms live in the page that creates them (the background page).
    const alarmTimers = new Map();
    const alarms = {
        create: (a, b) => {
            const name = typeof a === 'string' ? a : '';
            const info = (typeof a === 'string' ? b : a) || {};
            alarms.clear(name);
            const delay = info.when ? Math.max(0, info.when - Date.now())
                : (info.delayInMinutes !== undefined ? info.delayInMinutes : info.periodInMinutes || 0) * 60000;
            const alarm = { name, scheduledTime: Date.now() + delay, periodInMinutes: info.periodInMinutes };
            const fire = () => {
                alarms.onAlarm.fire(Object.assign({}, alarm));
                if (alarm.periodInMinutes) {
                    alarm.scheduledTime = Date.now() + alarm.periodInMinutes * 60000;
                    alarmTimers.set(name, { alarm, timer: setTimeout(fire, alarm.periodInMinutes * 60000) });
                } else {
                    alarmTimers.delete(name);
                }
            };
            alarmTimers.set(name, { alarm, timer: setTimeout(fire, delay) });
            return Promise.resolve();
        },
        get: name => Promise.resolve((alarmTimers.get(name || '') || {}).alarm),
        getAll: () => Promise.resolve([...alarmTimers.values()].map(a => a.alarm)),
        clear: name => {
            const entry = alarmTimers.get(name || '');
            if (entry) { clearTimeout(entry.timer); alarmTimers.delete(name || ''); }
            return Promise.resolve(!!entry);
        },
        clearAll: () => { [...alarmTimers.keys()].forEach(n => alarms.clear(n)); return Promise.resolve(true); },
        onAlarm: event(),
    };

    const listenerOnly = names => Object.fromEntries(names.map(n => [n, event()]));
    let menuId = 0;
    const menus = Object.assign({
        create: (props, callback) => { if (callback) setTimeout(callback, 0); return (props && props.id) || ++menuId; },
        update: () => Promise.resolve(),
        remove: () => Promise.resolve(),
        removeAll: () => Promise.resolve(),
        refresh: () => Promise.resolve(),
        ContextType: { ALL: 'all', PAGE: 'page', SELECTION: 'selection', LINK: 'link', IMAGE: 'image' },
    }, listenerOnly(['onClicked', 'onShown', 'onHidden']));

    // permissions.contains: everything asked for is in the manifest.
    const manifestPermissions = (EXT.manifest.permissions || []).concat(EXT.manifest.host_permissions || []);
    const granted = wanted => (wanted.permissions || []).every(p => manifestPermissions.includes(p)) &&
        (wanted.origins || []).every(o => manifestPermissions.some(p =>
            p === o || p === '<all_urls>' || ((p === '*://*/*' || p === 'https://*/*' || p === 'http://*/*') && /^(\*|https?):/.test(o))));
    // getDynamicRules({ ruleIds }).
    const byIds = (rules, filter) => (filter && filter.ruleIds) ? rules.filter(r => filter.ruleIds.includes(r.id)) : rules;

    const self = {
        id: EXT.id, name: EXT.name, shortName: EXT.manifest.short_name || EXT.name, version: EXT.manifest.version,
        description: EXT.manifest.description || '', enabled: true, type: 'extension', installType: 'normal',
        mayDisable: true, permissions: EXT.manifest.permissions || [], hostPermissions: EXT.manifest.host_permissions || [],
        optionsUrl: '', homepageUrl: EXT.manifest.homepage_url || '', offlineEnabled: true, icons: [],
    };
    const management = Object.assign({
        getSelf: () => Promise.resolve(self),
        get: id => id === EXT.id ? Promise.resolve(self) : Promise.reject(new Error('no extension ' + id)),
        getAll: () => Promise.resolve([self]),
        uninstallSelf: () => Promise.reject(new Error('extensions are removed on lumi://dodatki')),
    }, listenerOnly(['onInstalled', 'onUninstalled', 'onEnabled', 'onDisabled']));

    const browser = {
        management,
        runtime,
        extension: {
            getURL,
            inIncognitoContext: false,
            isAllowedIncognitoAccess: () => Promise.resolve(false),
            isAllowedFileSchemeAccess: () => Promise.resolve(false),
            getViews: () => [],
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
        tabs,
        windows,
        scripting,
        action,
        browserAction: action,
        pageAction: Object.assign({ show: () => Promise.resolve(), hide: () => Promise.resolve() }, action),
        alarms,
        notifications: Object.assign({
            create: (a, b) => {
                const options = (typeof a === 'string' ? b : a) || {};
                return call('notifications.create', { title: options.title || '', message: options.message || '' })
                    .then(() => (typeof a === 'string' ? a : String(Date.now())));
            },
            clear: () => Promise.resolve(true),
            getAll: () => Promise.resolve({}),
        }, listenerOnly(['onClicked', 'onClosed', 'onButtonClicked', 'onShown'])),
        permissions: Object.assign({
            // What the manifest asks for was granted when it was installed; optional
            // permissions are not offered yet (request says no).
            contains: wanted => Promise.resolve(granted(wanted || {})),
            request: wanted => Promise.resolve(granted(wanted || {})),
            remove: () => Promise.resolve(false),
            getAll: () => Promise.resolve({
                permissions: (EXT.manifest.permissions || []).filter(p => !String(p).includes(':') && p !== '<all_urls>'),
                origins: (EXT.manifest.host_permissions || []).concat((EXT.manifest.permissions || []).filter(p => String(p).includes(':') || p === '<all_urls>')),
            }),
        }, listenerOnly(['onAdded', 'onRemoved'])),
        contextMenus: menus,
        menus,
        commands: Object.assign({
            // The manifest's commands with their suggested shortcuts (LumiWeb has no
            // screen to change them yet).
            getAll: () => Promise.resolve(Object.entries(EXT.manifest.commands || {}).map(([name, c]) => ({
                name,
                description: (c && c.description) || '',
                shortcut: (c && c.suggested_key && (c.suggested_key.linux || c.suggested_key.default)) || '',
            }))),
        }, listenerOnly(['onCommand', 'onChanged'])),
        webNavigation: Object.assign({
            getFrame: details => call('webNavigation.getFrame', details || {}),
            getAllFrames: details => call('webNavigation.getAllFrames', details || {}),
        },
            listenerOnly(['onBeforeNavigate', 'onCommitted', 'onDOMContentLoaded', 'onCompleted', 'onErrorOccurred',
                'onCreatedNavigationTarget', 'onHistoryStateUpdated', 'onReferenceFragmentUpdated', 'onTabReplaced'])),
        webRequest: listenerOnly(['onBeforeRequest', 'onBeforeSendHeaders', 'onSendHeaders', 'onHeadersReceived',
            'onAuthRequired', 'onResponseStarted', 'onBeforeRedirect', 'onCompleted', 'onErrorOccurred']),
        idle: Object.assign({ queryState: () => Promise.resolve('active'), setDetectionInterval: () => {} }, listenerOnly(['onStateChanged'])),
        privacy: { network: {}, services: {}, websites: {} },
        downloads: Object.assign({ download: () => Promise.reject(new Error('downloads is not supported in LumiWeb yet')) },
            listenerOnly(['onCreated', 'onChanged', 'onErased'])),
        cookies: Object.assign({ get: () => Promise.resolve(null), getAll: () => Promise.resolve([]) }, listenerOnly(['onChanged'])),
        declarativeNetRequest: {
            getDynamicRules: filter => call('dnr.getDynamicRules').then(rules => byIds(rules, filter)),
            getSessionRules: filter => call('dnr.getSessionRules').then(rules => byIds(rules, filter)),
            updateDynamicRules: options => call('dnr.updateDynamicRules', options || {}),
            updateSessionRules: options => call('dnr.updateSessionRules', options || {}),
            getEnabledRulesets: () => Promise.resolve(((EXT.manifest.declarative_net_request || {}).rule_resources || [])
                .filter(r => r.enabled).map(r => r.id)),
            updateEnabledRulesets: () => Promise.resolve(),
            isRegexSupported: () => Promise.resolve({ isSupported: true }),
            setExtensionActionOptions: () => Promise.resolve(),
            getMatchedRules: () => Promise.resolve({ rulesMatchedInfo: [] }),
            testMatchOutcome: () => Promise.resolve({ matchedRules: [] }),
            MAX_NUMBER_OF_REGEX_RULES: 1000,
            MAX_NUMBER_OF_DYNAMIC_RULES: 30000,
            MAX_NUMBER_OF_SESSION_RULES: 30000,
            DYNAMIC_RULESET_ID: '_dynamic',
            SESSION_RULESET_ID: '_session',
            onRuleMatchedDebug: event(),
        },
    };

    // The background page starts: onInstalled the first time, onStartup after.
    if (isBackground) {
        const started = () => setTimeout(() => {
            receive();
            call('runtime.firstRun').then(first => {
                if (first) runtime.onInstalled.fire({ reason: 'install', temporary: false });
                else runtime.onStartup.fire();
            });
        }, 0);
        if (document.readyState === 'complete') started();
        else window.addEventListener('load', started, { once: true });
    }

    // chrome.* : the same functions, but a function as the last argument receives the
    // result (and runtime.lastError is set while it runs if the call failed).
    const chrome = {};
    const callbackify = (source, target) => {
        for (const [key, value] of Object.entries(source)) {
            if (typeof value === 'function') {
                target[key] = (...args) => {
                    const callback = typeof args[args.length - 1] === 'function' ? args.pop() : null;
                    let result;
                    try { result = value(...args); } catch (e) { result = Promise.reject(e); }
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
    // The `globalThis` of content scripts: the page's window plus `browser` and
    // `chrome` (libraries such as webextension-polyfill look for them there). Window
    // methods are bound to the window (they refuse another `this`), once each, so
    // they stay the same function.
    const bound = new WeakMap();
    const global = new Proxy(window, {
        get(target, key) {
            if (key === 'browser') return browser;
            if (key === 'chrome') return chrome;
            const value = Reflect.get(target, key);
            if (typeof value !== 'function' || value.prototype !== undefined) return value;
            if (!bound.has(value)) bound.set(value, value.bind(target));
            return bound.get(value);
        },
        set(target, key, value) { return Reflect.set(target, key, value); },
        has(target, key) { return key === 'browser' || key === 'chrome' || Reflect.has(target, key); },
    });
    return { browser, chrome, global };
}
