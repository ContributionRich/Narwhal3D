// SPDX-License-Identifier: GPL-3.0-or-later
//! EXTENSION (#1262): the change feed behind `narwhal.events_since` and
//! `narwhal.events_wait`.
//!
//! Once a frame the document, the selection and the running command are compared with what
//! they were a frame ago, and every difference becomes one event with the next revision.
//! The buffer is bounded. A reader that asks for more than it still holds is told
//! `resync_required` and gets no partial list. OURS: the event names, the bounds, and that
//! an object that appears and disappears within one frame is not reported.
//!
//! Every reply carries the feed's `session`, new each time the app starts. A reader that
//! passes back a session that is not this one holds revisions of an earlier run and is
//! told `resync_required`. Objects are remembered by a fingerprint, not by a copy, so a
//! large document is not held twice.
use crate::HostFacts;
use narwhal_automation::catalog::MAX_EVENT_WAIT_MS;
use narwhal_host_document::{Document, Id, Layer, Object};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

/// Events the buffer holds.
pub const MAX_EVENTS: usize = 1024;
/// Events in one reply; `more` says that there are others.
pub const MAX_EVENTS_PER_REPLY: usize = 256;

/// What the last frame looked like.
struct Seen {
    revision: u64,
    /// [`fingerprint`] of each object, not the object itself.
    objects: HashMap<Id, u64>,
    layers: HashMap<Id, Layer>,
    selection: HashSet<Id>,
    command: Option<String>,
}

pub(crate) struct Feed {
    /// This run's id: revisions of another run mean nothing here.
    session: String,
    seen: Option<Seen>,
    /// The revision of the newest event (0: none yet).
    revision: u64,
    /// (revision, the event without it), oldest first and without gaps.
    events: VecDeque<(u64, Value)>,
    /// The wait being served: its arguments and when it ends.
    waiting: Option<(Map<String, Value>, Instant)>,
}

impl Default for Feed {
    fn default() -> Self {
        Feed {
            session: Id::new_random().to_uuid_string(),
            seen: None,
            revision: 0,
            events: VecDeque::new(),
            waiting: None,
        }
    }
}

/// Feeds `Debug` text to a hasher without building the string.
struct HashWriter<'a>(&'a mut DefaultHasher);
impl std::fmt::Write for HashWriter<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.write(s.as_bytes());
        Ok(())
    }
}

/// Stands for the whole object: its attributes and geometry as written out, and its exact
/// master by checksum. Two objects with the same fingerprint are taken as the same.
fn fingerprint(o: &Object) -> u64 {
    use std::fmt::Write;
    let mut h = DefaultHasher::new();
    let _ = write!(HashWriter(&mut h), "{:?}{:?}", o.attributes, o.geometry);
    match &o.master {
        Some(m) => {
            h.write_u8(1);
            m.sha256.hash(&mut h);
            let _ = write!(HashWriter(&mut h), "{:?}", m.summary);
        }
        None => h.write_u8(0),
    }
    h.finish()
}

fn selection(doc: &Document, facts: &HostFacts) -> HashSet<Id> {
    match &facts.selection {
        Some(ids) => ids.iter().copied().collect(),
        None => doc.selection().iter().copied().collect(),
    }
}

/// (kind, id) of everything that is new, different or gone: the new and different in the
/// order of `now`, then the gone in id order.
fn differences<'a, K: Copy + Ord + Hash, T: PartialEq + 'a>(
    before: &HashMap<K, T>,
    now: impl Iterator<Item = (K, &'a T)>,
) -> Vec<(&'static str, K)> {
    let mut out = Vec::new();
    let mut kept = HashSet::new();
    for (id, value) in now {
        kept.insert(id);
        match before.get(&id) {
            None => out.push(("added", id)),
            Some(old) if old != value => out.push(("changed", id)),
            Some(_) => {}
        }
    }
    let mut gone: Vec<K> = before
        .keys()
        .filter(|id| !kept.contains(id))
        .copied()
        .collect();
    gone.sort_unstable();
    out.extend(gone.into_iter().map(|id| ("deleted", id)));
    out
}

impl Feed {
    fn push(&mut self, event: Value) {
        self.revision += 1;
        self.events.push_back((self.revision, event));
        if self.events.len() > MAX_EVENTS {
            self.events.pop_front();
        }
    }

    /// Compares this frame with the last one. The first call only looks.
    pub(crate) fn observe(&mut self, doc: &Document, facts: &HostFacts) {
        let command = facts.active_command.clone();
        let Some(mut seen) = self.seen.take() else {
            self.seen = Some(Seen {
                revision: doc.revision(),
                objects: doc.objects().map(|o| (o.id, fingerprint(o))).collect(),
                layers: doc.layers().iter().map(|l| (l.id, l.clone())).collect(),
                selection: selection(doc, facts),
                command,
            });
            return;
        };
        if seen.command != command {
            for (kind, name) in [
                ("command_ended", &seen.command),
                ("command_started", &command),
            ] {
                if let Some(name) = name {
                    self.push(json!({"kind":kind,"command":name}));
                }
            }
            seen.command = command;
        }
        if seen.revision != doc.revision() {
            let layers = doc.layers().iter().map(|l| (l.id, l));
            for (what, id) in differences(&seen.layers, layers) {
                let kind = format!("layer_{what}");
                self.push(json!({"kind":kind,"layer_id":id.to_uuid_string()}));
                match doc.layer(id) {
                    Some(l) => seen.layers.insert(id, l.clone()),
                    None => seen.layers.remove(&id),
                };
            }
            let now: Vec<(Id, u64)> = doc
                .object_ids()
                .iter()
                .filter_map(|id| doc.object(*id).map(|o| (*id, fingerprint(o))))
                .collect();
            for (what, id) in differences(&seen.objects, now.iter().map(|(id, f)| (*id, f))) {
                self.push(json!({"kind":what,"object_id":id.to_uuid_string()}));
            }
            seen.objects = now.into_iter().collect();
            seen.revision = doc.revision();
        }
        let now = selection(doc, facts);
        if seen.selection != now {
            self.push(json!({"kind":"selection_changed","selected":now.len()}));
            seen.selection = now;
        }
        self.seen = Some(seen);
    }

    /// The events after `since`, or `resync_required` when some of them are no longer held
    /// or `since` is not a revision of this session (`session`, when given, is not this
    /// run's).
    pub(crate) fn since(&self, since: u64, session: Option<&str>) -> Value {
        let first = self.events.front().map_or(self.revision + 1, |e| e.0);
        let other_run = session.is_some_and(|s| s != self.session);
        if other_run || since < first - 1 || since > self.revision {
            return json!({"status":"resync_required","revision":self.revision,
                "oldest_revision":first - 1,"session":self.session});
        }
        let after = || self.events.iter().filter(|e| e.0 > since);
        let events: Vec<Value> = after()
            .take(MAX_EVENTS_PER_REPLY)
            .map(|(revision, event)| {
                let mut event = event.clone();
                event["revision"] = json!(revision);
                event
            })
            .collect();
        let revision = events
            .last()
            .map_or(json!(since), |e| e["revision"].clone());
        let more = after().count() > events.len();
        json!({"status":"ok","revision":revision,"events":events,"more":more,
            "session":self.session})
    }

    /// One frame of a wait: the answer, or `None` to be asked again next frame. It answers
    /// at once when there is something to tell, and with no events when its time is over.
    pub(crate) fn wait(&mut self, args: &Map<String, Value>, now: Instant) -> Option<Value> {
        let since = args["revision"].as_u64().unwrap_or_default();
        let ms = args["timeout_ms"].as_u64().unwrap_or_default();
        let session = args.get("session").and_then(Value::as_str);
        let answer = self.since(since, session);
        let end = match &self.waiting {
            Some((same, end)) if same == args => *end,
            _ => now + Duration::from_millis(ms.min(MAX_EVENT_WAIT_MS)),
        };
        if answer["events"] == json!([]) && now < end {
            self.waiting = Some((args.clone(), end));
            return None;
        }
        self.waiting = None;
        Some(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(n: usize) -> Feed {
        let mut f = Feed::default();
        for _ in 0..n {
            f.push(json!({"kind":"selection_changed","selected":0}));
        }
        f
    }

    #[test]
    fn the_buffer_is_bounded_and_says_when_to_resync() {
        let f = filled(MAX_EVENTS + 5);
        assert_eq!(f.events.len(), MAX_EVENTS);
        let newest = (MAX_EVENTS + 5) as u64;
        // Revisions 1 to 5 are gone, so a reader at 4 has missed one; a reader at 5 has not.
        let late = f.since(4, None);
        assert_eq!(late["status"], "resync_required");
        assert_eq!(late["revision"], newest);
        assert_eq!(late["oldest_revision"], 5);
        assert!(late.get("events").is_none(), "no partial data");
        let page = f.since(5, None);
        assert_eq!(page["status"], "ok");
        assert_eq!(
            page["events"].as_array().unwrap().len(),
            MAX_EVENTS_PER_REPLY
        );
        assert_eq!(page["events"][0]["revision"], 6);
        assert_eq!(
            (&page["revision"], &page["more"]),
            (&json!(261), &json!(true))
        );
        let rest = f.since(newest - 2, None);
        assert_eq!(rest["events"].as_array().unwrap().len(), 2);
        assert_eq!(
            (&rest["revision"], &rest["more"]),
            (&json!(newest), &json!(false))
        );
        // Up to date, and a revision this session never gave out.
        let none = f.since(newest, None);
        assert_eq!(
            (&none["events"], &none["revision"]),
            (&json!([]), &json!(newest))
        );
        assert_eq!(f.since(newest + 1, None)["status"], "resync_required");
        assert_eq!(f.since(u64::MAX, None)["status"], "resync_required");
        assert_eq!(Feed::default().since(0, None)["status"], "ok");
    }

    #[test]
    fn a_wait_ends_on_an_event_or_at_its_time() {
        let mut f = filled(3);
        let t = Instant::now();
        let after = |ms| t + Duration::from_millis(ms);
        let args = |revision: u64, ms: u64| {
            let v = json!({"revision":revision,"timeout_ms":ms});
            v.as_object().unwrap().clone()
        };
        // Something to tell already, and a resync, are answered at once.
        assert_eq!(
            f.wait(&args(2, 1000), t).unwrap()["events"][0]["revision"],
            3
        );
        assert_eq!(
            f.wait(&args(9, 1000), t).unwrap()["status"],
            "resync_required"
        );
        assert_eq!(f.wait(&args(3, 0), t).unwrap()["events"], json!([]));
        assert!(f.wait(&args(3, 1000), t).is_none());
        assert!(f.wait(&args(3, 1000), after(999)).is_none());
        let empty = f.wait(&args(3, 1000), after(1000)).unwrap();
        assert_eq!(
            (&empty["status"], &empty["events"]),
            (&json!("ok"), &json!([]))
        );
        // The next wait with the same arguments has a time of its own.
        assert!(f.wait(&args(3, 1000), after(1500)).is_none());
        assert!(f.wait(&args(3, 1000), after(2400)).is_none());
        f.push(json!({"kind":"command_started","command":"Line"}));
        let early = f.wait(&args(3, 1000), after(2450)).unwrap();
        assert_eq!(early["events"][0]["command"], "Line");
        // No longer than the limit, whatever is asked.
        assert!(f.wait(&args(4, u64::MAX), after(3000)).is_none());
        assert!(
            f.wait(&args(4, u64::MAX), after(3000 + MAX_EVENT_WAIT_MS))
                .is_some()
        );
    }

    #[test]
    fn a_revision_of_another_run_asks_for_a_resync() {
        let before = filled(3);
        let now = filled(3);
        let old = before.since(0, None)["session"].clone();
        let mine = now.since(0, None)["session"].clone();
        assert_eq!(mine.as_str().unwrap().len(), 36);
        assert_ne!(old, mine, "each run has a session of its own");
        // The same revision means nothing in a run that started again.
        let restarted = now.since(2, old.as_str());
        assert_eq!(restarted["status"], "resync_required");
        assert_eq!(restarted["session"], mine);
        assert!(restarted.get("events").is_none());
        let same = now.since(2, mine.as_str());
        assert_eq!((&same["status"], &same["session"]), (&json!("ok"), &mine));
        assert_eq!(same["events"][0]["revision"], 3);
        let mut now = now;
        let args = json!({"revision":2,"timeout_ms":0,"session":old});
        let wait = now.wait(args.as_object().unwrap(), Instant::now()).unwrap();
        assert_eq!(wait["status"], "resync_required");
    }
}
