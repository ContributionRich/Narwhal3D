//! SPDX-License-Identifier: GPL-3.0-or-later
//! The AI change feed (#1262) through the host's own frames: what a person does while an
//! MCP client waits ends the wait, and the frames go on meanwhile.
use super::tests::{app, typed};
use super::App;
use narwhal_automation::host_service::{Channel, READY_PREFIX};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

const S: &str = "0123456789abcdef0123456789abcdef";

#[derive(Default)]
pub(super) struct Pipe {
    incoming: VecDeque<u8>,
    sent: Vec<u8>,
}

#[derive(Clone, Default)]
pub(super) struct Fake(Rc<RefCell<Pipe>>);

impl Channel for Fake {
    fn recv(&mut self, buf: &mut [u8]) -> std::io::Result<Option<usize>> {
        let mut p = self.0.borrow_mut();
        let n = buf.len().min(p.incoming.len());
        for (slot, byte) in buf.iter_mut().zip(p.incoming.drain(..n)) {
            *slot = byte;
        }
        Ok((n > 0).then_some(n))
    }
    fn send(&mut self, buf: &[u8]) -> std::io::Result<Option<usize>> {
        self.0.borrow_mut().sent.extend_from_slice(buf);
        Ok(Some(buf.len()))
    }
    fn eof(&mut self) -> std::io::Result<bool> {
        Ok(false)
    }
}

/// An app with an MCP client on its link.
pub(super) fn linked() -> (App, Fake) {
    let pipe = Fake::default();
    let mut a = app();
    let link = crate::automation::Automation::new(Box::new(pipe.clone()), S, "test", false);
    a.automation = Some(link.unwrap());
    a.automation_frame();
    let ready = std::mem::take(&mut pipe.0.borrow_mut().sent);
    assert_eq!(ready, format!("{READY_PREFIX}{S}\n").as_bytes());
    (a, pipe)
}

pub(super) fn ask(pipe: &Fake, seq: u64, tool: &str, args: Value) {
    let line = json!({"session":S,"seq":seq,"tool":tool,"arguments":args}).to_string() + "\n";
    pipe.0.borrow_mut().incoming.extend(line.as_bytes());
}

pub(super) fn reply(pipe: &Fake) -> Option<Value> {
    let sent = std::mem::take(&mut pipe.0.borrow_mut().sent);
    (!sent.is_empty()).then(|| serde_json::from_slice::<Value>(&sent).unwrap()["result"].clone())
}

fn kinds(r: &Value) -> Vec<&str> {
    let events = r["events"].as_array().unwrap();
    events.iter().map(|e| e["kind"].as_str().unwrap()).collect()
}

#[test]
fn a_wait_ends_when_the_person_draws_something() {
    let (mut a, pipe) = linked();
    ask(
        &pipe,
        1,
        "narwhal.events_wait",
        json!({"revision":0,"timeout_ms":4000}),
    );
    // The frames go on, each far shorter than the wait.
    let start = Instant::now();
    for _ in 0..20 {
        a.automation_frame();
        assert!(reply(&pipe).is_none(), "nothing has happened yet");
    }
    assert!(start.elapsed() < Duration::from_millis(3000));
    typed(&mut a, "Line\n");
    a.automation_frame();
    let r = reply(&pipe).expect("a command that starts ends the wait");
    assert_eq!(kinds(&r), ["command_started"]);
    assert_eq!(r["events"][0]["command"], "Line");
    typed(&mut a, "0,0,0\n4,0,0\n");
    ask(
        &pipe,
        2,
        "narwhal.events_wait",
        json!({"revision":r["revision"],"timeout_ms":4000}),
    );
    a.automation_frame();
    let r = reply(&pipe).unwrap();
    let id = a.scene.doc.objects[0].id_string();
    assert_eq!(kinds(&r), ["command_ended", "added"]);
    assert_eq!(r["events"][1]["object_id"], id.as_str());
    // The host's own selection, then Undo.
    a.scene.selected = vec![0];
    a.automation_frame();
    typed(&mut a, "Undo\n");
    ask(
        &pipe,
        3,
        "narwhal.events_since",
        json!({"revision":r["revision"]}),
    );
    a.automation_frame();
    let r = reply(&pipe).unwrap();
    assert_eq!(
        kinds(&r),
        ["selection_changed", "deleted", "selection_changed"]
    );
    assert_eq!(
        (&r["events"][0]["selected"], &r["events"][2]["selected"]),
        (&json!(1), &json!(0))
    );
    assert_eq!(r["events"][1]["object_id"], id.as_str());
}

#[test]
fn a_wait_with_nothing_new_ends_empty_and_frames_keep_running() {
    let (mut a, pipe) = linked();
    ask(
        &pipe,
        1,
        "narwhal.events_wait",
        json!({"revision":0,"timeout_ms":300}),
    );
    let start = Instant::now();
    let mut frames = 0;
    let r = loop {
        a.automation_frame();
        frames += 1;
        if let Some(r) = reply(&pipe) {
            break r;
        }
        assert!(start.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(1));
    };
    assert!(start.elapsed() >= Duration::from_millis(300));
    assert!(frames >= 5, "{frames} frames in one wait");
    assert_eq!((&r["status"], &r["events"]), (&json!("ok"), &json!([])));
}
