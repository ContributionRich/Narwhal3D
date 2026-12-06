//! Minimal buildable native contributor extension example (#235).
//!
//! Exercises the real version-1 C host ABI (`HostCoreBackend` -> `narwhal_host_core`):
//! 1. Opens a versioned `HostSession`.
//! 2. Allocates a generic input target object, a typed `DocumentHandle`, and a
//!    child `WindowHandle` bound to that document.
//! 3. Registers a stateful Rust `EventHandler` behind the SDK's panic-free FFI
//!    trampoline.
//! 4. Dispatches a synchronous `NormalizedInput::PointerMove` and verifies delivery.
//! 5. Submits a cooperative `NormalizedInput::ScheduledTick`, pumps with a
//!    bounded budget, polls to `TaskState::Completed`, and releases the receipt.
//! 6. Verifies both redraw requests succeeded and coalesced into one delivery.
//! 7. Performs ordered teardown: unregister -> invalidate document (cascades to
//!    window) -> invalidate object -> close_and_destroy.
//!
//! Offline execution against `HostCoreBackend` verifies the portable Rust/C ABI
//! contract; it is not actual Blender GUI host activation.

use narwhal_host_sdk::abi::OK;
use narwhal_host_sdk::{
    Event, EventHandler, HostBackend, HostCoreBackend, HostSession, NormalizedInput, ObjectHandle,
    SdkError, SessionHandle, TaskState, WindowHandle, MOD_SHIFT,
};

struct SampleExtension {
    session: SessionHandle,
    window: WindowHandle,
    pointer_events: usize,
    scheduled_ticks: usize,
    redraw_request_statuses: Vec<i32>,
}

impl EventHandler for SampleExtension {
    fn on_event(
        &mut self,
        _object: ObjectHandle,
        input: Result<NormalizedInput, SdkError>,
        _raw: Event,
    ) {
        match input {
            Ok(NormalizedInput::PointerMove { .. }) => {
                self.pointer_events += 1;
                // Worker/callback-safe coalesced redraw request on the window handle.
                let status = HostCoreBackend.redraw_request(self.session, self.window);
                self.redraw_request_statuses.push(status);
            }
            Ok(NormalizedInput::ScheduledTick { .. }) => {
                self.scheduled_ticks += 1;
                let status = HostCoreBackend.redraw_request(self.session, self.window);
                self.redraw_request_statuses.push(status);
            }
            _ => {}
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let backend = HostCoreBackend;
    let session = HostSession::open(&backend)?;
    let input_target = session.create_object()?;
    let document = session.create_document()?;
    let window = session.create_window(document)?;

    let registration = session.register_handler(SampleExtension {
        session: session.handle(),
        window,
        pointer_events: 0,
        scheduled_ticks: 0,
        redraw_request_statuses: Vec::new(),
    })?;

    // Synchronous normalized input dispatch.
    session.dispatch_input(
        input_target,
        NormalizedInput::PointerMove {
            x_q4: 160,
            y_q4: 96,
            modifiers: MOD_SHIFT,
        },
    )?;

    // Cooperative scheduled effect tick: submit -> pump -> poll -> release.
    let task = session.submit_input(
        input_target,
        NormalizedInput::ScheduledTick {
            tag: 1,
            sequence: 1,
        },
    )?;
    let completed = session.pump_tasks(1)?;
    assert_eq!(completed, 1);
    assert_eq!(session.poll_task(task)?, TaskState::Completed);
    session.release_task(task)?;

    // Unregister handler first so we can verify both redraw requests succeeded
    // before asserting they coalesced into a single delivery.
    let state = registration.unregister().map_err(|(_, err)| err)?;
    assert_eq!(state.pointer_events, 1);
    assert_eq!(state.scheduled_ticks, 1);
    assert_eq!(state.redraw_request_statuses, vec![OK, OK]);

    // First dispatch delivers the single coalesced redraw; second delivers none.
    let mut redraw_deliveries = 0usize;
    let first = session.dispatch_redraw(window, |w| {
        assert_eq!(w, window);
        redraw_deliveries += 1;
        Ok(())
    })?;
    let second = session.dispatch_redraw(window, |_| {
        redraw_deliveries += 1;
        Ok(())
    })?;
    assert!(first);
    assert!(!second);
    assert_eq!(redraw_deliveries, 1);

    // Invalidating the document atomically invalidates its child window.
    session.invalidate_document(document)?;
    assert_eq!(session.request_redraw(window), Err(SdkError::Stale));
    session.invalidate_object(input_target)?;
    session.close_and_destroy().map_err(|(_, err)| err)?;

    println!(
        "minimal_extension: ok (pointer_events={}, scheduled_ticks={}, coalesced_redraws={})",
        state.pointer_events, state.scheduled_ticks, redraw_deliveries
    );
    Ok(())
}
