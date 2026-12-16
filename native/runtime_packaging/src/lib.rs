// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline-verifiable Linux native runtime packaging provenance, symbol-manifest
//! verification, and isolated installed-candidate smoke qualification (#236).

pub mod canonical;
pub mod elf;
pub mod install;
pub mod launch;
pub mod provenance;
pub mod sha256;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use narwhal_host_core::{
    nh_callback_register, nh_callback_unregister, nh_dispatch, nh_object_create,
    nh_object_invalidate, nh_session_create, nh_session_destroy, Config, Event, OK, VERSION,
};

use crate::provenance::PackagingError;

static HANDSHAKE_LOCK: Mutex<()> = Mutex::new(());
static HANDSHAKE_CALLBACK_HITS: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn handshake_callback(userdata: usize, event: Event) {
    if userdata == 0x236 && event.payload == 0x0050_494c_4f54 {
        HANDSHAKE_CALLBACK_HITS.fetch_add(1, Ordering::SeqCst);
    }
}

/// Exercises the `narwhal_host_core` this tool itself links, as a check of the source tree.
/// It says nothing about an installed runtime: see `provenance::verify_runtime_exports` and
/// `launch::launch_installed_candidate` for that. Covers
/// session creation, object registration, callback registration, synchronous dispatch,
/// callback unregistration, object invalidation, and session destruction.
pub fn host_core_abi_handshake() -> Result<u32, PackagingError> {
    let _guard = HANDSHAKE_LOCK.lock().map_err(|_| {
        PackagingError::IncompatibleArtifact("host-core handshake lock poisoned".into())
    })?;
    let config = Config {
        version: VERSION,
        size: std::mem::size_of::<Config>() as u32,
        reserved: 0,
    };
    let session = nh_session_create(config);
    if session.status != OK {
        return Err(PackagingError::IncompatibleArtifact(format!(
            "nh_session_create failed with status {}",
            session.status
        )));
    }

    let object = nh_object_create(session.handle);
    if object.status != OK {
        let _ = nh_session_destroy(session.handle);
        return Err(PackagingError::IncompatibleArtifact(format!(
            "nh_object_create failed with status {}",
            object.status
        )));
    }

    let before = HANDSHAKE_CALLBACK_HITS.load(Ordering::SeqCst);
    // SAFETY: `handshake_callback` is a non-unwinding `extern "C"` function that
    // does not access the host-core registry or retain borrowed pointers, and it is
    // unregistered before `nh_session_destroy`.
    let callback = unsafe { nh_callback_register(session.handle, Some(handshake_callback), 0x236) };
    if callback.status != OK {
        let _ = nh_object_invalidate(session.handle, object.handle);
        let _ = nh_session_destroy(session.handle);
        return Err(PackagingError::IncompatibleArtifact(format!(
            "nh_callback_register failed with status {}",
            callback.status
        )));
    }

    let event = Event {
        version: VERSION,
        size: std::mem::size_of::<Event>() as u32,
        object: object.handle,
        kind: 1,
        reserved: 0,
        payload: 0x0050_494c_4f54,
    };
    let dispatch_status = nh_dispatch(session.handle, event);
    let after = HANDSHAKE_CALLBACK_HITS.load(Ordering::SeqCst);
    let unreg_status = nh_callback_unregister(session.handle, callback.handle);
    let inv_status = nh_object_invalidate(session.handle, object.handle);
    let destroy_status = nh_session_destroy(session.handle);

    if dispatch_status != OK || after <= before {
        return Err(PackagingError::IncompatibleArtifact(format!(
            "nh_dispatch handshake failed (status={dispatch_status}, hits={before}->{after})"
        )));
    }
    if unreg_status != OK || inv_status != OK || destroy_status != OK {
        return Err(PackagingError::IncompatibleArtifact(format!(
            "host-core teardown failed (unreg={unreg_status}, inv={inv_status}, destroy={destroy_status})"
        )));
    }

    Ok(VERSION)
}
