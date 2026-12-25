use super::transcript::*;
use super::transcript_ffi::*;
use std::sync::Mutex;
static LOCK: Mutex<()> = Mutex::new(());
fn cp(text: &str) -> Vec<u32> {
    text.chars().map(u32::from).collect()
}
fn wire(lines: &[&[u32]]) -> Vec<u8> {
    encode_lines(lines).unwrap()
}
fn call(handle: u64, r: Request, input: &[u8]) -> (u32, Reply) {
    let mut out = Reply::default();
    let rc = unsafe {
        narwhal_transcript_apply(handle, &r, 40, input.as_ptr(), input.len(), &mut out, 56)
    };
    (rc, out)
}
fn create() -> Reply {
    let (rc, out) = call(0, Request::default(), &[]);
    assert_eq!(rc, 0);
    out
}
#[test]
fn transcript_policies_and_unicode() {
    let mut raw = Transcript::new(0, false, false);
    raw.append(vec![cp("a\r\n\r"), vec![], vec![0xd800, 0, 0x1f600]])
        .unwrap();
    assert_eq!(&*raw.lines[0], &cp("a\r\n\r"));
    let mut capped = Transcript::new(2, true, false);
    capped
        .append(vec![cp("old"), cp("a\r\n\r"), cp("b\nc\n\n")])
        .unwrap();
    assert_eq!(
        capped.lines.iter().map(|l| l.to_vec()).collect::<Vec<_>>(),
        vec![cp("a"), cp("b\nc")]
    );
    capped.append(vec![cp("ΑΣ"), cp("İẞ😀")]).unwrap();
    assert_eq!(capped.search(&cp("ας")).unwrap(), vec![0]);
    assert_eq!(capped.search(&cp("i\u{307}ß")).unwrap(), vec![1]);
    assert!(capped.search(&cp("ss")).unwrap().is_empty());
    assert_eq!(lower(&[0xd800, 65], false), vec![0xd800, 97]);
    assert_eq!(points(&[65, 0, 0, 0]), Ok(vec![65]));
    assert_eq!(points(&[65, 0, 0]), Err(1));
    capped.prune(1).unwrap();
    assert_eq!(capped.search(&cp("ß")).unwrap(), vec![0]);
}
#[test]
fn transcript_slices_and_limits() {
    let mut t = Transcript::new(0, false, true);
    t.append(vec![cp("0"), cp("1"), cp("2")]).unwrap();
    assert_eq!(
        t.range(2, -1, -1).unwrap(),
        vec![&cp("2")[..], &cp("1")[..], &cp("0")[..]]
    );
    assert!(t.range(0, 3, 0).is_err());
    t.limit = 1;
    for _ in 0..500 {
        t.append(vec![cp("new")]).unwrap();
    }
    assert_eq!(t.lines.len(), 1);
    let rev = t.revision;
    t.revision = u64::MAX;
    assert_eq!(t.prune(1), Err(4));
    assert_eq!(t.lines.len(), 1);
    t.revision = rev;
    t.prune(900).unwrap();
    assert_eq!((t.points, t.lines.capacity()), (0, 0));
}
#[test]
fn transcript_immutable_snapshots_and_owner_isolation() {
    let _guard = LOCK.lock().unwrap();
    let mut s = create();
    let r = Request {
        op: 1,
        revision: s.revision,
        ..Request::default()
    };
    let (rc, added) = call(s.handle, r, &wire(&[&cp("first"), &cp("second")]));
    assert_eq!(rc, 0);
    s = added;
    let (rc, snap) = call(
        s.handle,
        Request {
            op: 4,
            revision: s.revision,
            a: 0,
            b: 2,
            c: 1,
            flags: 0,
        },
        &[],
    );
    assert_eq!(rc, 0);
    let other = create();
    let mut needed = 0;
    let mut data = vec![0; snap.bytes as usize];
    unsafe {
        assert_eq!(
            narwhal_transcript_read(
                other.handle,
                snap.token,
                snap.revision,
                data.as_mut_ptr(),
                data.len(),
                &mut needed
            ),
            2
        );
        assert_eq!(
            narwhal_transcript_read(
                s.handle,
                snap.token,
                snap.revision,
                std::ptr::null_mut(),
                0,
                &mut needed
            ),
            3
        );
    }
    assert_eq!(needed, snap.bytes as usize);
    let (rc, cleared) = call(
        s.handle,
        Request {
            op: 3,
            revision: s.revision,
            ..Request::default()
        },
        &[],
    );
    assert_eq!((rc, cleared.len), (0, 0));
    unsafe {
        assert_eq!(
            narwhal_transcript_read(
                s.handle,
                snap.token,
                snap.revision,
                data.as_mut_ptr(),
                data.len(),
                &mut needed
            ),
            0
        );
    }
    assert_eq!(data, wire(&[&cp("first"), &cp("second")]));
    assert_eq!(narwhal_transcript_release(other.handle, snap.token), 2);
    assert_eq!(narwhal_transcript_release(s.handle, snap.token), 0);
    assert_eq!(narwhal_transcript_release(s.handle, snap.token), 2);
    assert_eq!(narwhal_transcript_close(s.handle), 0);
    assert_eq!(narwhal_transcript_close(s.handle), 2);
    assert_eq!(narwhal_transcript_close(other.handle), 0);
}
#[test]
fn transcript_rejects_before_mutation() {
    let _guard = LOCK.lock().unwrap();
    let s = create();
    let request = Request {
        op: 1,
        revision: s.revision,
        ..Request::default()
    };
    let data = wire(&[&cp("once")]);
    let mut out = Reply::default();
    unsafe {
        assert_eq!(
            narwhal_transcript_apply(
                s.handle,
                &request,
                40,
                data.as_ptr(),
                data.len(),
                &mut out,
                55
            ),
            1
        );
    }
    assert_eq!(
        call(
            s.handle,
            Request {
                revision: s.revision + 1,
                ..request
            },
            &data
        )
        .0,
        2
    );
    assert_eq!(
        call(s.handle, request, &[1, 0, 0, 0, 255, 255, 255, 255]).0,
        4
    );
    assert_eq!(call(s.handle, request, &wire(&[&[0x110000]])).0, 1);
    let (rc, good) = call(s.handle, request, &data);
    assert_eq!((rc, good.len, good.revision), (0, 1, 2));
    assert_eq!(call(s.handle, request, &data).0, 2); // stale mutation cannot append twice
    narwhal_transcript_close(s.handle);
}
#[test]
fn transcript_clone_and_last_command() {
    let _guard = LOCK.lock().unwrap();
    let s = create();
    let (_, s) = call(
        s.handle,
        Request {
            op: 1,
            revision: s.revision,
            ..Request::default()
        },
        &wire(&[&cp("> Line"), &cp("output"), &cp("> Box"), &cp("done")]),
    );
    let (rc, copy) = call(
        s.handle,
        Request {
            op: 6,
            revision: s.revision,
            ..Request::default()
        },
        &[],
    );
    assert_eq!(rc, 0);
    assert_ne!(copy.handle, s.handle);
    let (rc, last) = call(
        copy.handle,
        Request {
            op: 8,
            revision: copy.revision,
            ..Request::default()
        },
        &[],
    );
    assert_eq!((rc, last.count), (0, 1));
    let mut data = vec![0; last.bytes as usize];
    let mut needed = 0;
    unsafe {
        assert_eq!(
            narwhal_transcript_read(
                copy.handle,
                last.token,
                last.revision,
                data.as_mut_ptr(),
                data.len(),
                &mut needed
            ),
            0
        );
    }
    assert_eq!(data, wire(&[&cp("Box")]));
    narwhal_transcript_close(s.handle);
    narwhal_transcript_close(copy.handle); // also disposes retained snapshot
    unsafe {
        assert_eq!(
            narwhal_transcript_read(
                copy.handle,
                last.token,
                last.revision,
                data.as_mut_ptr(),
                data.len(),
                &mut needed
            ),
            2
        );
    }
}

fn stats() -> [u64; 4] {
    let mut out = [0u64; 4];
    let rc = unsafe { narwhal_transcript_stats(out.as_mut_ptr(), 4) };
    assert_eq!(rc, 0);
    out
}

fn read_snapshot(handle: u64, snap: Reply) -> Vec<u8> {
    let mut data = vec![0u8; snap.bytes as usize];
    let mut needed = 0usize;
    let rc = unsafe {
        narwhal_transcript_read(
            handle,
            snap.token,
            snap.revision,
            if data.is_empty() {
                std::ptr::null_mut()
            } else {
                data.as_mut_ptr()
            },
            data.len(),
            &mut needed,
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(needed, snap.bytes as usize);
    assert_eq!(narwhal_transcript_release(handle, snap.token), 0);
    data
}

fn decode_u32_le(bytes: &[u8]) -> Vec<u32> {
    assert_eq!(bytes.len() % 4, 0);
    bytes
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect()
}

fn decode_u64_le(bytes: &[u8]) -> Vec<u64> {
    assert_eq!(bytes.len() % 8, 0);
    bytes
        .chunks_exact(8)
        .map(|chunk| {
            u64::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ])
        })
        .collect()
}

struct XorShift64(u64);
impl XorShift64 {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn range(&mut self, bound: usize) -> usize {
        (self.next() as usize) % bound
    }
    fn range_i64(&mut self, low: i64, high: i64) -> i64 {
        let span = (high - low) as u64;
        low + (self.next() % span) as i64
    }
}

fn py_slice_indices(len: usize, start: Option<i64>, stop: Option<i64>, step: i64) -> (i64, i64) {
    let n = len as i64;
    if step > 0 {
        let s = match start {
            None => 0,
            Some(v) if v < 0 => (n + v).max(0),
            Some(v) => v.min(n),
        };
        let e = match stop {
            None => n,
            Some(v) if v < 0 => (n + v).max(0),
            Some(v) => v.min(n),
        };
        (s, e)
    } else {
        let s = match start {
            None => n - 1,
            Some(v) if v < 0 => (n + v).max(-1),
            Some(v) => v.min(n - 1),
        };
        let e = match stop {
            None => -1,
            Some(v) if v < 0 => (n + v).max(-1),
            Some(v) => v.min(n - 1),
        };
        (s, e)
    }
}

#[test]
fn transcript_abi_capabilities_layouts_and_probe_witness() {
    let _guard = LOCK.lock().unwrap();
    assert_eq!(narwhal_transcript_abi(), 1);
    assert_eq!(narwhal_transcript_capabilities(), 7);
    assert_eq!(std::mem::size_of::<Request>(), 40);
    assert_eq!(std::mem::size_of::<Reply>(), 56);
    let baseline = stats();
    let (rc, created) = call(
        0,
        Request {
            op: 0,
            flags: 3, // normalize | unicode16
            revision: 0,
            a: 2,
            b: 0,
            c: 0,
        },
        &[],
    );
    assert_eq!(rc, 0);
    let handle = created.handle;
    let payload = wire(&[&cp("old"), &cp("> Box\r\n"), &cp("ΑΣ")]);
    let (rc, s) = call(
        handle,
        Request {
            op: 1,
            revision: created.revision,
            ..Request::default()
        },
        &payload,
    );
    assert_eq!((rc, s.len), (0, 2));
    let (rc, proj) = call(
        handle,
        Request {
            op: 4,
            revision: s.revision,
            a: 0,
            b: 2,
            c: 1,
            flags: 0,
        },
        &[],
    );
    assert_eq!((rc, proj.count, proj.kind), (0, 2, 1));
    assert_eq!(
        parse_lines(&read_snapshot(handle, proj)).unwrap(),
        vec![cp("> Box"), cp("ΑΣ")]
    );
    let (rc, last) = call(
        handle,
        Request {
            op: 8,
            revision: s.revision,
            ..Request::default()
        },
        &[],
    );
    assert_eq!((rc, last.count, last.kind), (0, 1, 1));
    assert_eq!(
        parse_lines(&read_snapshot(handle, last)).unwrap(),
        vec![cp("Box")]
    );
    let needle_bytes: Vec<u8> = cp("ας").iter().flat_map(|c| c.to_le_bytes()).collect();
    let (rc, found) = call(
        handle,
        Request {
            op: 5,
            revision: s.revision,
            ..Request::default()
        },
        &needle_bytes,
    );
    assert_eq!((rc, found.count, found.kind), (0, 1, 2));
    assert_eq!(decode_u64_le(&read_snapshot(handle, found)), vec![1]);
    let (rc, exported) = call(
        handle,
        Request {
            op: 7,
            revision: s.revision,
            ..Request::default()
        },
        &[],
    );
    assert_eq!((rc, exported.count, exported.kind), (0, 2, 3));
    assert_eq!(
        decode_u32_le(&read_snapshot(handle, exported)),
        cp("> Box\nΑΣ\n")
    );
    assert_eq!(narwhal_transcript_close(handle), 0);
    assert_eq!(stats(), baseline);
}

#[test]
fn transcript_policies_and_sustained_ring() {
    let _guard = LOCK.lock().unwrap();
    let mut raw = Transcript::new(0, false, true);
    let mut initial = vec![cp("> same\r\n"), vec![], cp("> same"), cp("a\nb")];
    for i in 0..600 {
        initial.push(cp(&i.to_string()));
    }
    raw.append(initial).unwrap();
    assert_eq!(raw.lines.len(), 604);
    assert_eq!(
        raw.range(0, 4, 1).unwrap(),
        vec![
            &cp("> same\r\n")[..],
            &[][..],
            &cp("> same")[..],
            &cp("a\nb")[..]
        ]
    );
    raw.prune(raw.lines.len() - 200).unwrap();
    assert_eq!(raw.lines.len(), 200);
    for (idx, expected) in (400..600).enumerate() {
        assert_eq!(
            raw.lines[idx].as_ref(),
            cp(&expected.to_string()).as_slice()
        );
    }
    let (rc, mut h) = call(
        0,
        Request {
            op: 0,
            flags: 3,
            a: 3,
            ..Request::default()
        },
        &[],
    );
    assert_eq!(rc, 0);
    let handle = h.handle;
    for i in 0..600 {
        let line = cp(&format!("{i}\n\r\n"));
        let (rc, next) = call(
            handle,
            Request {
                op: 1,
                revision: h.revision,
                ..Request::default()
            },
            &wire(&[&line]),
        );
        assert_eq!(rc, 0);
        assert_eq!(next.handle, handle);
        h = next;
    }
    let (rc, snap) = call(
        handle,
        Request {
            op: 4,
            revision: h.revision,
            a: 0,
            b: h.len as i64,
            c: 1,
            flags: 0,
        },
        &[],
    );
    assert_eq!(rc, 0);
    assert_eq!(
        parse_lines(&read_snapshot(handle, snap)).unwrap(),
        vec![cp("597"), cp("598"), cp("599")]
    );
    let (rc, cleared) = call(
        handle,
        Request {
            op: 3,
            revision: h.revision,
            ..Request::default()
        },
        &[],
    );
    assert_eq!((rc, cleared.handle, cleared.len), (0, handle, 0));
    let (rc, after) = call(
        handle,
        Request {
            op: 1,
            revision: cleared.revision,
            ..Request::default()
        },
        &wire(&[&cp("next")]),
    );
    assert_eq!((rc, after.handle, after.len), (0, handle, 1));
    assert_eq!(narwhal_transcript_close(handle), 0);
}

#[test]
fn transcript_seeded_list_equivalence() {
    let mut rng = XorShift64(707);
    let mut t = Transcript::new(0, false, true);
    let mut reference: Vec<Vec<u32>> = Vec::new();
    let choices: [Vec<u32>; 5] = [
        vec![],
        cp("x\n\n"),
        cp("> Line"),
        vec![0xd800, 0x1f600, 0],
        cp("ΑΣ İ e\u{0301}"),
    ];
    let steps = [-5i64, -1, 1, 3];
    for _ in 0..3000 {
        match rng.range(5) {
            0 => {
                let line = choices[rng.range(choices.len())].clone();
                t.append(vec![line.clone()]).unwrap();
                reference.push(line);
            }
            1 => {
                let count = rng.range(8);
                let batch: Vec<Vec<u32>> =
                    (0..count).map(|_| cp(&rng.range(99).to_string())).collect();
                t.append(batch.clone()).unwrap();
                reference.extend(batch);
            }
            2 => {
                let n = rng.range_i64(-20, 20);
                let cut = if n < 0 {
                    (reference.len() as i64 + n).max(0) as usize
                } else {
                    (n as usize).min(reference.len())
                };
                t.prune(cut).unwrap();
                reference.drain(..cut);
            }
            3 => {
                let start = Some(rng.range_i64(-30, 30));
                let stop = Some(rng.range_i64(-30, 30));
                let step = steps[rng.range(steps.len())];
                let (s, e) = py_slice_indices(reference.len(), start, stop, step);
                let actual: Vec<Vec<u32>> = t
                    .range(s, e, step)
                    .unwrap()
                    .into_iter()
                    .map(|l| l.to_vec())
                    .collect();
                let mut expected = Vec::new();
                let mut i = s;
                while if step > 0 { i < e } else { i > e } {
                    expected.push(reference[i as usize].clone());
                    i += step;
                }
                assert_eq!(actual, expected);
            }
            _ => {
                t.prune(t.lines.len()).unwrap();
                reference.clear();
            }
        }
        assert_eq!(t.lines.len(), reference.len());
        assert_eq!(t.lines.is_empty(), reference.is_empty());
        let all: Vec<Vec<u32>> = t.lines.iter().map(|l| l.to_vec()).collect();
        assert_eq!(all, reference);
    }
}

#[test]
fn transcript_indices_and_detached_snapshots() {
    let _guard = LOCK.lock().unwrap();
    let s = create();
    let (rc, s) = call(
        s.handle,
        Request {
            op: 1,
            revision: s.revision,
            ..Request::default()
        },
        &wire(&[&cp("a"), &cp("b"), &cp("c")]),
    );
    assert_eq!(rc, 0);
    // Reverse slice, huge steps, empty tail, and invalid step=0 / out-of-bounds.
    let (rc, rev_snap) = call(
        s.handle,
        Request {
            op: 4,
            revision: s.revision,
            a: 2,
            b: -1,
            c: -1,
            flags: 0,
        },
        &[],
    );
    assert_eq!(rc, 0);
    assert_eq!(
        parse_lines(&read_snapshot(s.handle, rev_snap)).unwrap(),
        vec![cp("c"), cp("b"), cp("a")]
    );
    let (rc, huge_fwd) = call(
        s.handle,
        Request {
            op: 4,
            revision: s.revision,
            a: 0,
            b: 3,
            c: i64::MAX,
            flags: 0,
        },
        &[],
    );
    assert_eq!(rc, 0);
    assert_eq!(
        parse_lines(&read_snapshot(s.handle, huge_fwd)).unwrap(),
        vec![cp("a")]
    );
    let (rc, huge_rev) = call(
        s.handle,
        Request {
            op: 4,
            revision: s.revision,
            a: 2,
            b: -1,
            c: i64::MIN,
            flags: 0,
        },
        &[],
    );
    assert_eq!(rc, 0);
    assert_eq!(
        parse_lines(&read_snapshot(s.handle, huge_rev)).unwrap(),
        vec![cp("c")]
    );
    assert_eq!(
        call(
            s.handle,
            Request {
                op: 4,
                revision: s.revision,
                a: 0,
                b: 3,
                c: 0,
                flags: 0,
            },
            &[],
        )
        .0,
        1
    );
    assert_eq!(
        call(
            s.handle,
            Request {
                op: 4,
                revision: s.revision,
                a: 0,
                b: 4,
                c: 1,
                flags: 0,
            },
            &[],
        )
        .0,
        1
    );
    // Detached snapshot survives clear().
    let (rc, snap) = call(
        s.handle,
        Request {
            op: 4,
            revision: s.revision,
            a: 0,
            b: 3,
            c: 1,
            flags: 0,
        },
        &[],
    );
    assert_eq!(rc, 0);
    let (rc, cleared) = call(
        s.handle,
        Request {
            op: 3,
            revision: s.revision,
            ..Request::default()
        },
        &[],
    );
    assert_eq!((rc, cleared.len), (0, 0));
    assert_eq!(
        parse_lines(&read_snapshot(s.handle, snap)).unwrap(),
        vec![cp("a"), cp("b"), cp("c")]
    );
    let (rc, empty_tail) = call(
        s.handle,
        Request {
            op: 4,
            revision: cleared.revision,
            a: 0,
            b: 0,
            c: 1,
            flags: 0,
        },
        &[],
    );
    assert_eq!((rc, empty_tail.count), (0, 0));
    assert!(parse_lines(&read_snapshot(s.handle, empty_tail))
        .unwrap()
        .is_empty());
    assert_eq!(narwhal_transcript_close(s.handle), 0);
}

#[test]
fn transcript_unicode_lower_not_casefold() {
    let mut t = Transcript::new(0, false, true);
    let lines = vec![
        cp("ΑΣ"),
        cp("ΣΑ"),
        cp("1\u{0345}Σ"),
        cp("A\u{0345}Σ"),
        cp("İ"),
        cp("ẞ"),
        cp("e\u{0301}😀"),
        vec![0xd800, b'A' as u32],
        cp("> Box"),
    ];
    t.append(lines).unwrap();
    assert_eq!(t.search(&cp("ας")).unwrap(), vec![0]);
    assert!(t.search(&cp("ασ")).unwrap().is_empty());
    assert_eq!(t.search(&cp("σα")).unwrap(), vec![1]);
    // 1\u0345Σ has no preceding Cased -> non-final sigma; A\u0345Σ has preceding Cased -> final sigma.
    assert_eq!(t.search(&cp("1\u{0345}σ")).unwrap(), vec![2]);
    assert_eq!(t.search(&cp("a\u{0345}ς")).unwrap(), vec![3]);
    assert_eq!(t.search(&cp("i\u{0307}")).unwrap(), vec![4]);
    assert_eq!(t.search(&cp("ß")).unwrap(), vec![5]);
    assert!(t.search(&cp("ss")).unwrap().is_empty());
    assert_eq!(t.search(&[0xd800, b'a' as u32]).unwrap(), vec![7]);
    assert_eq!(t.search(&cp("😀")).unwrap(), vec![6]);
    assert_eq!(t.search(&cp("Box")).unwrap(), vec![8]);
    assert_eq!(t.last_command(), vec![&cp("Box")[..]]);
    t.append(vec![cp("> ")]).unwrap();
    assert_eq!(t.last_command(), vec![&[] as &[u32]]);
    t.prune(t.lines.len()).unwrap();
    assert!(t.last_command().is_empty());
}

#[test]
fn transcript_full_unicode_lower_domain() {
    for unicode16 in [false, true] {
        let mut t = Transcript::new(0, false, unicode16);
        let mut start = 0u32;
        while start < 0x110000 {
            let end = (start + 8192).min(0x110000);
            let chunk: Vec<u32> = (start..end).collect();
            t.prune(t.lines.len()).unwrap();
            t.append(vec![chunk.clone()]).unwrap();
            assert_eq!(t.lines[0].as_ref(), chunk.as_slice());
            let lowered = lower(&chunk, unicode16);
            assert_eq!(t.search(&lowered).unwrap(), vec![0], "chunk {start:#x}");
            start = end;
        }
    }
}

#[test]
fn transcript_append_many_atomic_admission() {
    let _guard = LOCK.lock().unwrap();
    let s = create();
    let (rc, s) = call(
        s.handle,
        Request {
            op: 1,
            revision: s.revision,
            ..Request::default()
        },
        &wire(&[&cp("original")]),
    );
    assert_eq!(rc, 0);
    // Out-of-range codepoint in second line must not commit first line.
    let bad = wire(&[&cp("yes"), &[0x110000]]);
    assert_eq!(
        call(
            s.handle,
            Request {
                op: 1,
                revision: s.revision,
                ..Request::default()
            },
            &bad,
        )
        .0,
        1
    );
    // Truncated wire payload must not mutate.
    let mut truncated = wire(&[&cp("yes"), &cp("truncated")]);
    truncated.pop();
    assert_eq!(
        call(
            s.handle,
            Request {
                op: 1,
                revision: s.revision,
                ..Request::default()
            },
            &truncated,
        )
        .0,
        1
    );
    // Empty append succeeds cleanly while preserving original line.
    let (rc, s2) = call(
        s.handle,
        Request {
            op: 1,
            revision: s.revision,
            ..Request::default()
        },
        &wire(&[]),
    );
    assert_eq!((rc, s2.len), (0, 1));
    let (rc, snap) = call(
        s2.handle,
        Request {
            op: 4,
            revision: s2.revision,
            a: 0,
            b: 1,
            c: 1,
            flags: 0,
        },
        &[],
    );
    assert_eq!(rc, 0);
    assert_eq!(
        parse_lines(&read_snapshot(s2.handle, snap)).unwrap(),
        vec![cp("original")]
    );
    assert_eq!(narwhal_transcript_close(s2.handle), 0);
}

#[test]
fn transcript_projection_traffic_and_single_batch() {
    let _guard = LOCK.lock().unwrap();
    let s = create();
    let all: Vec<Vec<u32>> = (0..20_000).map(|i| cp(&i.to_string())).collect();
    let refs: Vec<&[u32]> = all.iter().map(Vec::as_slice).collect();
    let (rc, s) = call(
        s.handle,
        Request {
            op: 1,
            revision: s.revision,
            ..Request::default()
        },
        &wire(&refs),
    );
    assert_eq!((rc, s.len), (0, 20_000));
    let (rc, tail) = call(
        s.handle,
        Request {
            op: 4,
            revision: s.revision,
            a: 19_985,
            b: 20_000,
            c: 1,
            flags: 0,
        },
        &[],
    );
    assert_eq!((rc, tail.count), (0, 15));
    assert!(tail.bytes < 1000);
    let expected_tail: Vec<Vec<u32>> = (19_985..20_000).map(|i| cp(&i.to_string())).collect();
    assert_eq!(
        parse_lines(&read_snapshot(s.handle, tail)).unwrap(),
        expected_tail
    );
    let new_wire = wire(&[&cp("new")]);
    assert_eq!(new_wire.len(), 4 + 4 + 3 * 4);
    let (rc, s2) = call(
        s.handle,
        Request {
            op: 1,
            revision: s.revision,
            ..Request::default()
        },
        &new_wire,
    );
    assert_eq!((rc, s2.len), (0, 20_001));
    let (rc, one) = call(
        s2.handle,
        Request {
            op: 4,
            revision: s2.revision,
            a: 20_000,
            b: 20_001,
            c: 1,
            flags: 0,
        },
        &[],
    );
    assert_eq!(rc, 0);
    assert_eq!(
        parse_lines(&read_snapshot(s2.handle, one)).unwrap(),
        vec![cp("new")]
    );
    assert_eq!(narwhal_transcript_close(s2.handle), 0);
}

#[test]
fn transcript_lifetime_copy_stats_and_admission() {
    let _guard = LOCK.lock().unwrap();
    let baseline = stats();
    // Invalid create flags rejected without allocating an instance.
    assert_eq!(
        call(
            0,
            Request {
                op: 0,
                flags: 4,
                ..Request::default()
            },
            &[],
        )
        .0,
        1
    );
    assert_eq!(stats(), baseline);
    let s = create();
    let (rc, s) = call(
        s.handle,
        Request {
            op: 1,
            revision: s.revision,
            ..Request::default()
        },
        &wire(&[&cp("data")]),
    );
    assert_eq!(rc, 0);
    // Stale revision on clone rejected without allocating an instance.
    assert_eq!(
        call(
            s.handle,
            Request {
                op: 6,
                revision: s.revision + 1,
                ..Request::default()
            },
            &[],
        )
        .0,
        2
    );
    assert_eq!(stats()[0], baseline[0] + 1);
    let (rc, cloned) = call(
        s.handle,
        Request {
            op: 6,
            revision: s.revision,
            ..Request::default()
        },
        &[],
    );
    assert_eq!(rc, 0);
    assert_ne!(cloned.handle, s.handle);
    let (rc, cloned2) = call(
        cloned.handle,
        Request {
            op: 1,
            revision: cloned.revision,
            ..Request::default()
        },
        &wire(&[&cp("independent")]),
    );
    assert_eq!((rc, cloned2.len), (0, 2));
    // Original unchanged.
    let (rc, snap) = call(
        s.handle,
        Request {
            op: 4,
            revision: s.revision,
            a: 0,
            b: 1,
            c: 1,
            flags: 0,
        },
        &[],
    );
    assert_eq!(rc, 0);
    // Wrong revision read rejected.
    let mut needed = 0usize;
    let mut buf = vec![0u8; snap.bytes as usize];
    unsafe {
        assert_eq!(
            narwhal_transcript_read(
                s.handle,
                snap.token,
                snap.revision + 1,
                buf.as_mut_ptr(),
                buf.len(),
                &mut needed
            ),
            2
        );
        // Invalid read arguments rejected with rc=1.
        assert_eq!(
            narwhal_transcript_read(
                s.handle,
                snap.token,
                snap.revision,
                buf.as_mut_ptr(),
                buf.len(),
                std::ptr::null_mut()
            ),
            1
        );
        assert_eq!(
            narwhal_transcript_read(
                s.handle,
                snap.token,
                snap.revision,
                std::ptr::null_mut(),
                1,
                &mut needed
            ),
            1
        );
        assert_eq!(
            narwhal_transcript_read(
                s.handle,
                snap.token,
                snap.revision,
                buf.as_mut_ptr(),
                MAX_WIRE + 1,
                &mut needed
            ),
            1
        );
    }
    assert_eq!(
        parse_lines(&read_snapshot(s.handle, snap)).unwrap(),
        vec![cp("data")]
    );
    assert_eq!(narwhal_transcript_close(s.handle), 0);
    assert_eq!(narwhal_transcript_close(s.handle), 2);
    assert_eq!(
        call(
            s.handle,
            Request {
                op: 1,
                revision: s.revision,
                ..Request::default()
            },
            &wire(&[&cp("closed")]),
        )
        .0,
        2
    );
    assert_eq!(narwhal_transcript_close(cloned.handle), 0);
    assert_eq!(stats(), baseline);
}

#[test]
fn transcript_export_op7_golden_and_surrogate() {
    let _guard = LOCK.lock().unwrap();
    let s = create();
    let (rc, empty_exp) = call(
        s.handle,
        Request {
            op: 7,
            revision: s.revision,
            ..Request::default()
        },
        &[],
    );
    assert_eq!((rc, empty_exp.count, empty_exp.bytes), (0, 0, 0));
    assert!(read_snapshot(s.handle, empty_exp).is_empty());
    let (rc, s) = call(
        s.handle,
        Request {
            op: 1,
            revision: s.revision,
            ..Request::default()
        },
        &wire(&[&cp("a\ninside"), &cp("İ😀")]),
    );
    assert_eq!(rc, 0);
    let (rc, exp) = call(
        s.handle,
        Request {
            op: 7,
            revision: s.revision,
            ..Request::default()
        },
        &[],
    );
    assert_eq!((rc, exp.count), (0, 2));
    assert_eq!(
        decode_u32_le(&read_snapshot(s.handle, exp)),
        cp("a\ninside\nİ😀\n")
    );
    let (rc, s) = call(
        s.handle,
        Request {
            op: 3,
            revision: s.revision,
            ..Request::default()
        },
        &[],
    );
    assert_eq!(rc, 0);
    let (rc, s) = call(
        s.handle,
        Request {
            op: 1,
            revision: s.revision,
            ..Request::default()
        },
        &wire(&[&[0xd800]]),
    );
    assert_eq!(rc, 0);
    let (rc, sur_exp) = call(
        s.handle,
        Request {
            op: 7,
            revision: s.revision,
            ..Request::default()
        },
        &[],
    );
    assert_eq!(rc, 0);
    assert_eq!(
        decode_u32_le(&read_snapshot(s.handle, sur_exp)),
        vec![0xd800, 10]
    );
    assert_eq!(narwhal_transcript_close(s.handle), 0);
}

#[test]
fn transcript_extreme_limits_and_normalization() {
    let mut t = Transcript::new(usize::MAX, true, true);
    t.append(vec![cp("x\r\n\r\n")]).unwrap();
    assert_eq!(t.lines.len(), 1);
    assert_eq!(t.lines[0].as_ref(), cp("x").as_slice());
}

#[test]
fn transcript_stress_lifecycle_memory_and_interrupted_reads() {
    let _guard = LOCK.lock().unwrap();
    let mut rng = XorShift64(70717);
    let baseline = stats();
    let mut last_handle = 0u64;
    for cycle in 0..200usize {
        let mut s = create();
        assert!(s.handle > last_handle);
        last_handle = s.handle;
        let initial: Vec<Vec<u32>> = (0..512)
            .map(|i| {
                let mut line = cp(&format!("{cycle}:{i}:ΑΣ😀"));
                line.push(0xd800);
                line
            })
            .collect();
        let refs: Vec<&[u32]> = initial.iter().map(Vec::as_slice).collect();
        let (rc, next) = call(
            s.handle,
            Request {
                op: 1,
                revision: s.revision,
                ..Request::default()
            },
            &wire(&refs),
        );
        assert_eq!(rc, 0);
        s = next;
        let (rc, snapshot) = call(
            s.handle,
            Request {
                op: 4,
                revision: s.revision,
                a: 0,
                b: initial.len() as i64,
                c: 1,
                flags: 0,
            },
            &[],
        );
        assert_eq!(rc, 0);
        let mut reference = initial.clone();
        for _ in 0..30 {
            let count = 1 + rng.range(19);
            let batch: Vec<Vec<u32>> = (0..count)
                .map(|_| vec![b'x' as u32; rng.range(50)])
                .collect();
            let batch_refs: Vec<&[u32]> = batch.iter().map(Vec::as_slice).collect();
            let (rc, next) = call(
                s.handle,
                Request {
                    op: 1,
                    revision: s.revision,
                    ..Request::default()
                },
                &wire(&batch_refs),
            );
            assert_eq!(rc, 0);
            s = next;
            reference.extend(batch);
            let cut = rng.range(reference.len() + 1);
            let (rc, next) = call(
                s.handle,
                Request {
                    op: 2,
                    revision: s.revision,
                    a: cut as i64,
                    ..Request::default()
                },
                &[],
            );
            assert_eq!(rc, 0);
            s = next;
            reference.drain(..cut);
            let tail_start = reference.len().saturating_sub(15);
            let (rc, tail_snap) = call(
                s.handle,
                Request {
                    op: 4,
                    revision: s.revision,
                    a: tail_start as i64,
                    b: reference.len() as i64,
                    c: 1,
                    flags: 0,
                },
                &[],
            );
            assert_eq!(rc, 0);
            assert_eq!(
                parse_lines(&read_snapshot(s.handle, tail_snap)).unwrap(),
                reference[tail_start..]
            );
        }
        let (rc, other) = call(
            s.handle,
            Request {
                op: 6,
                revision: s.revision,
                ..Request::default()
            },
            &[],
        );
        assert_eq!(rc, 0);
        let (rc, other_cleared) = call(
            other.handle,
            Request {
                op: 3,
                revision: other.revision,
                ..Request::default()
            },
            &[],
        );
        assert_eq!(rc, 0);
        let (rc, _) = call(
            other.handle,
            Request {
                op: 1,
                revision: other_cleared.revision,
                ..Request::default()
            },
            &wire(&[&cp("independent")]),
        );
        assert_eq!(rc, 0);
        if cycle % 2 == 1 {
            assert_eq!(
                parse_lines(&read_snapshot(s.handle, snapshot)).unwrap(),
                initial
            );
            assert_eq!(narwhal_transcript_close(s.handle), 0);
        } else {
            assert_eq!(narwhal_transcript_close(s.handle), 0);
            let mut needed = 0usize;
            let rc = unsafe {
                narwhal_transcript_read(
                    s.handle,
                    snapshot.token,
                    snapshot.revision,
                    std::ptr::null_mut(),
                    0,
                    &mut needed,
                )
            };
            assert_eq!(rc, 2);
        }
        assert_eq!(narwhal_transcript_close(other.handle), 0);
        if cycle % 25 == 0 {
            assert_eq!(stats(), baseline);
        }
    }
    assert_eq!(stats(), baseline);
}
#[test]
fn command_history_ring_search_and_clear_contract() {
    // 500-line ring cap: oldest drops at 501, keeping line1..=line500.
    let mut ring = Transcript::new(500, true, false);
    for i in 0..501 {
        ring.append(vec![cp(&format!("line{i}"))]).unwrap();
    }
    assert_eq!(ring.lines.len(), 500);
    assert_eq!(&*ring.lines[0], &cp("line1"));
    assert_eq!(&*ring.lines[499], &cp("line500"));
    assert!(ring.search(&cp("line0")).unwrap().is_empty());

    // Small cap and duplicate-entry overwrite preserve ring order.
    let mut small = Transcript::new(3, true, false);
    for i in 0..5 {
        small.append(vec![cp(&format!("c{i}"))]).unwrap();
    }
    assert_eq!(
        small.range(0, small.lines.len() as i64, 1).unwrap(),
        vec![&cp("c2")[..], &cp("c3")[..], &cp("c4")[..]]
    );
    let mut dup = Transcript::new(2, true, false);
    dup.append(vec![cp("a"), cp("b"), cp("a")]).unwrap();
    assert_eq!(
        dup.range(0, dup.lines.len() as i64, 1).unwrap(),
        vec![&cp("b")[..], &cp("a")[..]]
    );

    // Trailing CR/LF stripped, tail ranges, case-insensitive search, empty needle refused.
    let mut hist = Transcript::new(10, true, false);
    hist.append(vec![cp("_Line\n"), cp("_Circle\r")]).unwrap();
    assert_eq!(
        hist.range(0, hist.lines.len() as i64, 1).unwrap(),
        vec![&cp("_Line")[..], &cp("_Circle")[..]]
    );
    hist.prune(hist.lines.len()).unwrap();
    assert!(hist.lines.is_empty());
    hist.append(vec![
        cp("_Line 0,0,0 1,1,0"),
        cp("_Circle 5,5 10"),
        cp("_Line 0,0,0 -1,0,0"),
        cp("_SelNone"),
    ])
    .unwrap();
    assert_eq!(hist.range(4, 4, 1).unwrap().len(), 0);
    assert_eq!(hist.range(3, 4, 1).unwrap(), vec![&cp("_SelNone")[..]]);
    assert_eq!(
        hist.range(2, 4, 1).unwrap(),
        vec![&cp("_Line 0,0,0 -1,0,0")[..], &cp("_SelNone")[..]]
    );
    assert_eq!(hist.search(&cp("line")).unwrap(), vec![0, 2]);
    assert_eq!(hist.search(&cp("LINE")).unwrap(), vec![0, 2]);
    assert_eq!(hist.search(&cp("circle")).unwrap(), vec![1]);
    assert_eq!(hist.search(&cp("0,0,0")).unwrap(), vec![0, 2]);
    assert_eq!(hist.search(&cp("SelNone")).unwrap(), vec![3]);
    assert!(hist.search(&cp("zzz")).unwrap().is_empty());
    assert_eq!(hist.search(&[]), Err(1));

    // Search indices re-index after ring eviction.
    let mut reindex = Transcript::new(2, true, false);
    reindex.append(vec![cp("_Line")]).unwrap();
    reindex.append(vec![cp("_Box")]).unwrap();
    reindex.append(vec![cp("_Line")]).unwrap();
    assert_eq!(reindex.search(&cp("Line")).unwrap(), vec![1]);

    // Clear drops every line and leaves the buffer usable again.
    hist.prune(hist.lines.len()).unwrap();
    assert!(hist.lines.is_empty());
    hist.append(vec![cp("again")]).unwrap();
    assert_eq!(
        hist.range(0, hist.lines.len() as i64, 1).unwrap(),
        vec![&cp("again")[..]]
    );
}

/// The CPython-derived Unicode tables are frozen data (their generators were retired with
/// the Python app): pin what they produce over every code point, so an edit to any lower
/// mapping, Cased or Case_Ignorable run, or non-printable range goes red. The probes are the
/// retired generator's: `lower(ch)`, then `"A"+ch+"Σ"` and `"1"+ch+"Σ"`, whose final sigma
/// reveals Cased and Case_Ignorable as CPython's final-sigma rule saw them.
#[test]
fn frozen_unicode_tables_are_pinned_over_every_code_point() {
    fn fnv(h: &mut u64, v: u32) {
        for b in v.to_le_bytes() {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(0x100_0000_01b3);
        }
    }
    let mut prints = Vec::new();
    for version16 in [false, true] {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for c in 0..0x11_0000u32 {
            if (0xd800..=0xdfff).contains(&c) {
                continue;
            }
            for v in lower(&[c], version16) {
                fnv(&mut h, v);
            }
            fnv(&mut h, u32::MAX);
            for probe in [0x41, 0x31] {
                fnv(
                    &mut h,
                    *lower(&[probe, c, 0x3a3], version16).last().unwrap(),
                );
            }
        }
        prints.push(h);
    }
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &(lo, hi) in crate::unicode16::NONPRINTABLE {
        fnv(&mut h, lo);
        fnv(&mut h, hi);
    }
    prints.push(h);
    // Spot values a reader can check: full mappings, final sigma, a Lt titlecase.
    assert_eq!(lower(&cp("\u{130}"), true), cp("i\u{307}"));
    assert_eq!(lower(&cp("A\u{3a3}"), true), cp("a\u{3c2}"));
    assert_eq!(lower(&cp("1\u{3a3}"), true), cp("1\u{3c3}"));
    assert_eq!(lower(&cp("\u{1c5}"), false), cp("\u{1c6}"));
    assert_eq!(
        prints,
        [
            0x2d39_34ee_cd88_1d75,
            0x13aa_3c57_f6b3_328b,
            0xfdad_c45d_6c59_bec3
        ],
        "frozen Unicode table fingerprints"
    );
}
