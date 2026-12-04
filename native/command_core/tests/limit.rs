//! Runs alone in its own process: it owns the whole bounded session table.
use narwhal_command_core::*;
use std::mem::size_of;
use std::ptr;

fn create(prompt: &mut [u8]) -> SessionResult {
    let config = SessionConfig {
        version: ABI_VERSION,
        size: size_of::<SessionConfig>() as u32,
        command: 1,
        reserved: 0,
        document_revision: 0,
        context: ptr::null(),
    };
    let mut out = ReplyRecord {
        version: ABI_VERSION,
        size: size_of::<ReplyRecord>() as u32,
        request: 0,
        document_revision: 0,
        transition: 0,
        effect_kind: 0,
        flags: 0,
        reserved: 0,
        effect: 0,
        effect_revision: 0,
        point: [0.0; 3],
        prompt: if prompt.is_empty() {
            ptr::null_mut()
        } else {
            prompt.as_mut_ptr()
        },
        prompt_capacity: prompt.len(),
        prompt_len: 0,
        message: ptr::null_mut(),
        message_capacity: 0,
        message_len: 0,
    };
    unsafe { nc_session_create(&config, &mut out) }
}

#[test]
fn the_session_table_is_bounded_and_sizing_never_allocates() {
    assert_eq!(nc_session_count(), 0);
    assert_eq!(create(&mut []).status, CAPACITY);
    assert_eq!(
        nc_session_count(),
        0,
        "a capacity refusal must not create a session"
    );
    let mut buffer = [0u8; 64];
    let handles: Vec<_> = (0..SESSIONS)
        .map(|_| {
            let r = create(&mut buffer);
            assert_eq!(r.status, OK);
            r.session
        })
        .collect();
    assert_eq!(nc_session_count(), SESSIONS as u32);
    assert_eq!(create(&mut buffer).status, LIMIT);
    assert_eq!(nc_session_destroy(handles[17]), OK);
    let reused = create(&mut buffer);
    assert_eq!(reused.status, OK);
    assert_eq!(reused.session.slot, handles[17].slot);
    assert_ne!(reused.session.generation, handles[17].generation);
    for h in handles.iter().filter(|h| **h != handles[17]) {
        assert_eq!(nc_session_destroy(*h), OK);
    }
    assert_eq!(nc_session_destroy(reused.session), OK);
    assert_eq!(nc_session_count(), 0);
}
