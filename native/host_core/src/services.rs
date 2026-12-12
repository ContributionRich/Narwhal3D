//! Typed native lifetime scopes and coalesced display requests. No geometry authority.
use super::*;
use scheduler::CLOSED;
handle!(DocumentHandle);
handle!(WindowHandle);
result!(DocumentResult, DocumentHandle);
result!(WindowResult, WindowHandle);
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RedrawResult {
    pub status: i32,
    pub delivered: u32,
}
/// Synchronous host hook. No unwind; no borrowed state survives the call.
pub type RedrawCallback = unsafe extern "C" fn(usize, WindowHandle) -> i32;
fn document(s: &mut Session, h: DocumentHandle) -> bool {
    matches!(
        get(&mut s.objects, h.slot, h.generation),
        Some(HostObject::Document)
    )
}
fn allocate(r: &mut Registry, h: SessionHandle, value: HostObject) -> Result<ObjectHandle, i32> {
    let s = r.idle_session(h)?;
    if !s.accepting_tasks {
        return Err(CLOSED);
    }
    if s.objects.len() == OBJECTS && s.objects.iter().all(Option::is_some) {
        return Err(CAPACITY);
    }
    let generation = r.generation().ok_or(CAPACITY)?;
    let s = r.session(h).ok_or(STALE)?;
    let slot = insert(&mut s.objects, OBJECTS, generation, value).ok_or(CAPACITY)?;
    Ok(ObjectHandle { slot, generation })
}
#[no_mangle]
pub extern "C" fn nh_document_create(h: SessionHandle) -> DocumentResult {
    let mut handle = DocumentHandle::default();
    let status = locked(|r| match allocate(r, h, HostObject::Document) {
        Ok(value) => {
            handle = DocumentHandle {
                slot: value.slot,
                generation: value.generation,
            };
            OK
        }
        Err(e) => e,
    });
    DocumentResult { status, handle }
}
#[no_mangle]
pub extern "C" fn nh_window_create(h: SessionHandle, doc: DocumentHandle) -> WindowResult {
    let mut handle = WindowHandle::default();
    let status = locked(|r| {
        let s = match r.idle_session(h) {
            Ok(s) => s,
            Err(e) => return e,
        };
        if !document(s, doc) {
            return STALE;
        }
        match allocate(
            r,
            h,
            HostObject::Window {
                document: doc,
                redraw: false,
            },
        ) {
            Ok(value) => {
                handle = WindowHandle {
                    slot: value.slot,
                    generation: value.generation,
                };
                OK
            }
            Err(e) => e,
        }
    });
    WindowResult { status, handle }
}
#[no_mangle]
pub extern "C" fn nh_document_invalidate(h: SessionHandle, doc: DocumentHandle) -> i32 {
    locked(|r| {
        let s = match r.idle_session(h) {
            Ok(s) => s,
            Err(e) => return e,
        };
        if !document(s, doc) {
            return STALE;
        }
        for item in &mut s.objects {
            if matches!(item.as_ref().map(|e|e.value), Some(HostObject::Window {document, ..}) if document == doc)
            {
                *item = None;
            }
        }
        s.objects[doc.slot as usize - 1] = None;
        OK
    })
}
#[no_mangle]
pub extern "C" fn nh_window_invalidate(h: SessionHandle, window: WindowHandle) -> i32 {
    locked(|r| {
        let s = match r.idle_session(h) {
            Ok(s) => s,
            Err(e) => return e,
        };
        if !matches!(
            get(&mut s.objects, window.slot, window.generation),
            Some(HostObject::Window { .. })
        ) {
            return STALE;
        }
        s.objects[window.slot as usize - 1] = None;
        OK
    })
}
/// Worker-safe publication only. Repeated requests consume one bit per live window.
#[no_mangle]
pub extern "C" fn nh_redraw_request(h: SessionHandle, window: WindowHandle) -> i32 {
    locked(|r| {
        let Some(s) = r.session(h) else { return STALE };
        if !s.accepting_tasks {
            return CLOSED;
        }
        let Some(HostObject::Window { redraw, .. }) =
            get(&mut s.objects, window.slot, window.generation)
        else {
            return STALE;
        };
        *redraw = true;
        OK
    })
}
pub(super) fn clear_redraws(s: &mut Session) {
    for e in s.objects.iter_mut().flatten() {
        if let HostObject::Window { redraw, .. } = &mut e.value {
            *redraw = false;
        }
    }
}
/// Host must enforce its owning thread before calling. Successful delivery means
/// the hook accepted a redraw notification, not that a frame has been displayed.
/// Failed hooks leave the request pending. New requests during delivery survive.
/// # Safety
/// Callback and userdata must remain valid through synchronous completion. The
/// callback must not unwind or wait for same-session teardown; it is fenced BUSY.
#[no_mangle]
pub unsafe extern "C" fn nh_redraw_dispatch(
    h: SessionHandle,
    window: WindowHandle,
    callback: Option<RedrawCallback>,
    userdata: usize,
) -> RedrawResult {
    let Some(callback) = callback else {
        return RedrawResult {
            status: MALFORMED,
            delivered: 0,
        };
    };
    let mut dispatch = false;
    let status = locked(|r| {
        let s = match r.idle_session(h) {
            Ok(s) => s,
            Err(e) => return e,
        };
        if !s.accepting_tasks {
            return CLOSED;
        }
        let Some(HostObject::Window { redraw, .. }) =
            get(&mut s.objects, window.slot, window.generation)
        else {
            return STALE;
        };
        if *redraw {
            *redraw = false;
            s.in_flight = true;
            dispatch = true;
        }
        OK
    });
    if status != OK || !dispatch {
        return RedrawResult {
            status,
            delivered: 0,
        };
    }
    let result = unsafe { callback(userdata, window) };
    let status = match REGISTRY.lock() {
        Ok(mut r) => match r.session(h) {
            Some(s) => {
                if result != OK {
                    let Some(HostObject::Window { redraw, .. }) =
                        get(&mut s.objects, window.slot, window.generation)
                    else {
                        // Invalidation and destruction cannot succeed while fenced.
                        s.in_flight = false;
                        return RedrawResult {
                            status: FAILED,
                            delivered: 0,
                        };
                    };
                    *redraw = true;
                }
                s.in_flight = false;
                if result == OK {
                    OK
                } else {
                    FAILED
                }
            }
            None => STALE,
        },
        Err(_) => FAILED,
    };
    RedrawResult {
        status,
        delivered: u32::from(status == OK),
    }
}
