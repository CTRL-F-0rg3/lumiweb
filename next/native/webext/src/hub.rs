//! Hub: messages between the parts of an extension — its background page, its
//! other pages (popup, options) and its content scripts in tabs — and the calls
//! those parts make that need the browser (tabs, scripting…).
//!
//! Everything goes through the extension's API URL (`__lumiweb/api`, see lib.rs),
//! answered by the engine on its network thread. A part that wants to receive
//! (it added an onMessage/onConnect listener, or opened a port) opens an *inbox*
//! and keeps one request to `hub.poll` waiting on it; deliveries answer that
//! request. A `runtime.sendMessage` request waits for the receiver's reply. So no
//! engine needs a way to call into a page: an engine only has to answer requests
//! later (a future), which every engine's custom-protocol support allows.
//!
//! Calls that need the browser's state (`tabs.query`…) are queued for the engine's
//! main thread (`take_calls`), which answers them through their `Reply`.
//!
//! Inboxes of pages that went away stop polling: a waiting poll is answered empty
//! after POLL_SECONDS, and an inbox not polled for FORGET_SECONDS is removed.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures_channel::oneshot;
use serde_json::{json, Value};

const POLL_SECONDS: u64 = 25;
const FORGET_SECONDS: u64 = 70;
/// How long a sender waits for an answer before getting `undefined`.
const REPLY_SECONDS: u64 = 300;

/// Where a part of an extension runs.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    /// One of the extension's own pages: background, popup, options.
    Page,
    /// A content script in a tab (engine view id) and frame (0 = top).
    Content { tab: u32, frame: u32 },
}

/// Who made an API call.
#[derive(Clone, Debug)]
pub struct Caller {
    /// The extension's moz-extension host.
    pub uuid: String,
    /// The extension id (runtime.id).
    pub id: String,
    pub place: Place,
    /// The URL of the calling page (the web page, for a content script).
    pub url: String,
    /// For an extension page shown in a frame of a web page: that page's tab and
    /// the frame (receivers get them in `sender`, as in Firefox).
    pub embedded_in: Option<(u32, u32)>,
}

impl Caller {
    /// The `sender` object receivers get (runtime.MessageSender).
    pub fn sender(&self) -> Value {
        match &self.place {
            Place::Page => match self.embedded_in {
                Some((tab, frame)) => json!({
                    "id": self.id, "url": self.url, "frameId": frame,
                    "tab": { "id": tab, "windowId": 1 },
                }),
                None => json!({ "id": self.id, "url": self.url }),
            },
            Place::Content { tab, frame } => json!({
                "id": self.id, "url": self.url, "frameId": frame,
                "tab": { "id": tab, "url": self.url, "windowId": 1 },
            }),
        }
    }
}

/// A call for the engine's main thread, and where its answer goes.
pub struct Call {
    pub name: String,
    pub args: Value,
    pub caller: Caller,
    pub reply: Reply,
}

/// The answer to a `Call`: Ok(result) or Err(message for lastError).
pub struct Reply(oneshot::Sender<Result<Value, String>>);

impl Reply {
    pub fn send(self, result: Result<Value, String>) {
        let _ = self.0.send(result);
    }
}

struct Inbox {
    uuid: String,
    place: Place,
    /// The address of the page or frame it is in.
    url: String,
    queue: VecDeque<Value>,
    waiter: Option<(oneshot::Sender<Vec<Value>>, Instant)>,
    seen: Instant,
}

/// A message waiting for an answer from `remaining` receivers.
struct Pending {
    answer: Option<oneshot::Sender<Value>>,
    remaining: usize,
    since: Instant,
}

#[derive(Default)]
struct State {
    next: u64,
    inboxes: HashMap<u64, Inbox>,
    pending: HashMap<u64, Pending>,
    /// Port id -> the two inboxes it joins.
    ports: HashMap<u64, (u64, u64)>,
    calls: VecDeque<Call>,
}

impl State {
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn deliver(&mut self, inbox: u64, item: Value) {
        if let Some(b) = self.inboxes.get_mut(&inbox) {
            match b.waiter.take() {
                Some((waiter, _)) => {
                    let mut batch: Vec<Value> = b.queue.drain(..).collect();
                    batch.push(item);
                    if let Err(batch) = waiter.send(batch) {
                        // The page stopped waiting: keep them for its next poll.
                        b.queue.extend(batch);
                    }
                }
                None => b.queue.push_back(item),
            }
        }
    }

    /// Inboxes of extension `uuid` in `place` (Page: every page; Content with a
    /// tab: that tab's frames, or only `frame` if given).
    fn targets(&self, uuid: &str, to: &Place, frame: Option<u32>, except: u64) -> Vec<u64> {
        let mut list: Vec<u64> = self
            .inboxes
            .iter()
            .filter(|(id, b)| **id != except && b.uuid == uuid)
            .filter(|(_, b)| match (to, &b.place) {
                (Place::Page, Place::Page) => true,
                (Place::Content { tab, .. }, Place::Content { tab: t, frame: f }) => tab == t && frame.is_none_or(|x| x == *f),
                _ => false,
            })
            .map(|(id, _)| *id)
            .collect();
        list.sort();
        list
    }
}

pub struct Hub {
    state: Mutex<State>,
    /// Wakes the engine's main thread when a Call is queued.
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Hub {
    pub fn new(wake: Box<dyn Fn() + Send + Sync>) -> Hub {
        Hub { state: Mutex::new(State::default()), wake }
    }

    /// A part starts receiving; returns its inbox id.
    pub fn open(&self, caller: &Caller) -> u64 {
        let mut s = self.state.lock().unwrap();
        let id = s.id();
        s.inboxes.insert(
            id,
            Inbox {
                uuid: caller.uuid.clone(),
                place: caller.place.clone(),
                url: caller.url.clone(),
                queue: VecDeque::new(),
                waiter: None,
                seen: Instant::now(),
            },
        );
        id
    }

    /// The next deliveries for `inbox` (waits up to POLL_SECONDS; [] then). An
    /// unknown inbox gets null, so the page opens a new one.
    pub async fn poll(&self, inbox: u64) -> Value {
        let receiver = {
            let mut s = self.state.lock().unwrap();
            let Some(b) = s.inboxes.get_mut(&inbox) else { return Value::Null };
            b.seen = Instant::now();
            if !b.queue.is_empty() {
                return Value::Array(b.queue.drain(..).collect());
            }
            let (sender, receiver) = oneshot::channel();
            b.waiter = Some((sender, Instant::now()));
            receiver
        };
        Value::Array(receiver.await.unwrap_or_default())
    }

    /// runtime.sendMessage from `caller` (with its inbox, if it has one, so it does
    /// not get its own message) to the extension's pages, or, `to_tab`, to its
    /// content scripts in a tab (tabs.sendMessage). Resolves to the first answer;
    /// Err if nobody receives.
    pub async fn send(&self, caller: &Caller, from: u64, message: Value, to_tab: Option<(u32, Option<u32>)>) -> Result<Value, String> {
        let receiver = {
            let mut s = self.state.lock().unwrap();
            let place = match to_tab {
                Some((tab, _)) => Place::Content { tab, frame: 0 },
                None => Place::Page,
            };
            let targets = s.targets(&caller.uuid, &place, to_tab.and_then(|t| t.1), from);
            if targets.is_empty() {
                return Err("Could not establish connection. Receiving end does not exist.".into());
            }
            let id = s.id();
            let (sender, receiver) = oneshot::channel();
            s.pending.insert(id, Pending { answer: Some(sender), remaining: targets.len(), since: Instant::now() });
            let item = json!({ "type": "message", "id": id, "message": message, "sender": caller.sender() });
            for target in targets {
                s.deliver(target, item.clone());
            }
            receiver
        };
        Ok(receiver.await.unwrap_or(Value::Null))
    }

    /// A receiver's answer to message `id`; `answered` false = it had no answer.
    pub fn reply(&self, id: u64, answered: bool, response: Value) {
        let mut s = self.state.lock().unwrap();
        let Some(p) = s.pending.get_mut(&id) else { return };
        p.remaining = p.remaining.saturating_sub(1);
        if answered {
            if let Some(answer) = p.answer.take() {
                let _ = answer.send(json!({ "response": response }));
            }
        }
        if p.remaining == 0 || p.answer.is_none() {
            if let Some(p) = s.pending.remove(&id) {
                if let Some(answer) = p.answer {
                    let _ = answer.send(json!({}));
                }
            }
        }
    }

    /// runtime.connect / tabs.connect: a port from `from` (the caller's inbox) to
    /// the first receiver. Returns the port id, Err if nobody listens.
    pub fn connect(&self, caller: &Caller, from: u64, name: &str, to_tab: Option<(u32, Option<u32>)>) -> Result<u64, String> {
        let mut s = self.state.lock().unwrap();
        let place = match to_tab {
            Some((tab, _)) => Place::Content { tab, frame: 0 },
            None => Place::Page,
        };
        let targets = s.targets(&caller.uuid, &place, to_tab.and_then(|t| t.1), from);
        let Some(&target) = targets.first() else {
            return Err("Could not establish connection. Receiving end does not exist.".into());
        };
        let port = s.id();
        s.ports.insert(port, (from, target));
        s.deliver(target, json!({ "type": "connect", "port": port, "name": name, "sender": caller.sender() }));
        Ok(port)
    }

    /// A message on a port, from inbox `from` to the other end.
    pub fn post(&self, port: u64, from: u64, message: Value) {
        let mut s = self.state.lock().unwrap();
        let Some(&(a, b)) = s.ports.get(&port) else { return };
        let other = if from == a { b } else { a };
        s.deliver(other, json!({ "type": "port", "port": port, "message": message }));
    }

    pub fn disconnect(&self, port: u64, from: u64) {
        let mut s = self.state.lock().unwrap();
        let Some((a, b)) = s.ports.remove(&port) else { return };
        let other = if from == a { b } else { a };
        s.deliver(other, json!({ "type": "disconnect", "port": port }));
    }

    /// The frames of `tab` where extension `uuid` has content scripts listening, as
    /// webNavigation describes them ({frameId, parentFrameId, url}; the parent of a
    /// frame is not known, so it is the top document).
    pub fn frames(&self, uuid: &str, tab: u32) -> Vec<Value> {
        let s = self.state.lock().unwrap();
        let mut seen: Vec<u32> = Vec::new();
        let mut frames = Vec::new();
        for inbox in s.inboxes.values().filter(|b| b.uuid == uuid) {
            let Place::Content { tab: t, frame } = inbox.place else { continue };
            if t != tab || seen.contains(&frame) {
                continue;
            }
            seen.push(frame);
            let parent: i64 = if frame == 0 { -1 } else { 0 };
            frames.push(json!({ "frameId": frame, "parentFrameId": parent, "url": inbox.url, "errorOccurred": false }));
        }
        frames.sort_by_key(|f| f["frameId"].as_u64());
        frames
    }

    /// An API event (tabs.onUpdated…) for the pages of extension `uuid`, or of
    /// every extension when `uuid` is None.
    pub fn event(&self, uuid: Option<&str>, name: &str, args: Value) {
        let mut s = self.state.lock().unwrap();
        let targets: Vec<u64> = s
            .inboxes
            .iter()
            .filter(|(_, b)| b.place == Place::Page && uuid.is_none_or(|u| b.uuid == u))
            .map(|(id, _)| *id)
            .collect();
        let item = json!({ "type": "event", "name": name, "args": args });
        for target in targets {
            s.deliver(target, item.clone());
        }
    }

    /// Queues a call for the main thread and waits for its answer.
    pub async fn call(&self, caller: &Caller, name: &str, args: Value) -> Result<Value, String> {
        let (sender, receiver) = oneshot::channel();
        self.state.lock().unwrap().calls.push_back(Call {
            name: name.to_string(),
            args,
            caller: caller.clone(),
            reply: Reply(sender),
        });
        (self.wake)();
        receiver.await.unwrap_or_else(|_| Err("the browser did not answer".into()))
    }

    /// The main thread takes the calls queued since last time.
    pub fn take_calls(&self) -> Vec<Call> {
        self.state.lock().unwrap().calls.drain(..).collect()
    }

    /// Ends waits that went on too long and forgets inboxes of pages that are gone.
    /// Cheap; the engine calls it every turn.
    pub fn sweep(&self) {
        let mut s = self.state.lock().unwrap();
        let now = Instant::now();
        for b in s.inboxes.values_mut() {
            if b.waiter.as_ref().is_some_and(|(_, since)| now - *since > Duration::from_secs(POLL_SECONDS)) {
                if let Some((waiter, _)) = b.waiter.take() {
                    let _ = waiter.send(Vec::new());
                }
                b.seen = now;
            }
        }
        let gone: Vec<u64> = s
            .inboxes
            .iter()
            .filter(|(_, b)| b.waiter.is_none() && now - b.seen > Duration::from_secs(FORGET_SECONDS))
            .map(|(id, _)| *id)
            .collect();
        for id in &gone {
            s.inboxes.remove(id);
        }
        // Ports with a vanished end tell the other end.
        let dead: Vec<(u64, u64)> = s
            .ports
            .iter()
            .filter_map(|(port, (a, b))| {
                let a_gone = gone.contains(a);
                let b_gone = gone.contains(b);
                if a_gone || b_gone {
                    Some((*port, if a_gone { *b } else { *a }))
                } else {
                    None
                }
            })
            .collect();
        for (port, other) in dead {
            s.ports.remove(&port);
            s.deliver(other, json!({ "type": "disconnect", "port": port }));
        }
        let stale: Vec<u64> =
            s.pending.iter().filter(|(_, p)| now - p.since > Duration::from_secs(REPLY_SECONDS)).map(|(id, _)| *id).collect();
        for id in stale {
            if let Some(p) = s.pending.remove(&id) {
                if let Some(answer) = p.answer {
                    let _ = answer.send(json!({}));
                }
            }
        }
    }

    /// Forgets everything of extension `uuid` (it was switched off or removed).
    pub fn forget_extension(&self, uuid: &str) {
        let mut s = self.state.lock().unwrap();
        s.inboxes.retain(|_, b| b.uuid != uuid);
    }

    /// Forgets the content-script inboxes of a closed tab.
    pub fn forget_tab(&self, tab: u32) {
        let mut s = self.state.lock().unwrap();
        s.inboxes.retain(|_, b| !matches!(b.place, Place::Content { tab: t, .. } if t == tab));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_executor::block_on;

    fn caller(place: Place) -> Caller {
        Caller { uuid: "u".into(), id: "x@y".into(), place, url: "https://a.b/".into(), embedded_in: None }
    }

    #[test]
    fn message_from_content_reaches_background_and_back() {
        let hub = Hub::new(Box::new(|| {}));
        let background = hub.open(&caller(Place::Page));
        let content = caller(Place::Content { tab: 3, frame: 0 });
        std::thread::scope(|scope| {
            let sent = scope.spawn(|| block_on(hub.send(&content, 0, json!({"ping": 1}), None)));
            let batch = block_on(hub.poll(background));
            let item = &batch[0];
            assert_eq!(item["message"]["ping"], 1);
            assert_eq!(item["sender"]["tab"]["id"], 3);
            hub.reply(item["id"].as_u64().unwrap(), true, json!("pong"));
            assert_eq!(sent.join().unwrap().unwrap(), json!({"response": "pong"}));
        });
    }

    #[test]
    fn nobody_listening_is_an_error_and_ports_carry_messages() {
        let hub = Hub::new(Box::new(|| {}));
        let content = caller(Place::Content { tab: 1, frame: 0 });
        assert!(block_on(hub.send(&content, 0, json!(1), None)).is_err());
        let background = hub.open(&caller(Place::Page));
        let mine = hub.open(&content);
        let port = hub.connect(&content, mine, "p", None).unwrap();
        hub.post(port, mine, json!("hi"));
        let batch = block_on(hub.poll(background));
        assert_eq!(batch[0]["type"], "connect");
        assert_eq!(batch[1]["message"], "hi");
        hub.post(port, background, json!("back"));
        assert_eq!(block_on(hub.poll(mine))[0]["message"], "back");
    }
}
