# Host core — bounded offline contract pilot (#215, first batch)

Dependency-free Rust, C-compatible version-1 ABI, static linkage first. This is
an executable portable foundation with an opt-in native Blender callback pilot
under `host/`, not a complete host-service API. The Rust crate has no Python,
Blender headers, DNA/RNA access, or Blender pointer interpretation. The C++ pilot
enforces main-thread entry and explicit replacement/destruction guards. C++ owns Blender pointers;
these handles identify registry entries only, not Blender memory.

## Contract

`include/host_core.h` matches the `repr(C)` Rust types. Initialize version to
`NH_ABI_VERSION`, size to `sizeof(struct)`, reserved fields to zero. Version 1
requires exact sizes, rejects unknown versions, and reserves event kind zero.
Other nonzero kinds and the integer payload are application-defined opaque data,
not invented Blender event semantics. Events are passed by value, synchronously,
in callback registration-slot order (slot reuse can change order). No event queue.

Session, object and callback handles are distinct C/Rust types with opaque slot
and generation fields. Zero is invalid. Generations are process-wide monotonically
assigned and never wrap; exhaustion returns CAPACITY. Session ownership is checked
on every child operation. Destroy invalidates all children; object invalidation
rejects future events, even after slot reuse. Handles are not persistent across
processes, security capabilities, pointers or serialization identifiers.

Bounds: 16 concurrent sessions, 64 objects/session, 32 callbacks/session. Storage
uses bounded-length Vecs, allocated on demand; this is not allocation-free or a
hard real-time API. Failed attempts may consume generation numbers.

### Teardown / drain

Dispatch validates the session/object, copies at most 32 callbacks into a fixed
stack snapshot and marks that session in flight under the registry mutex. It then
releases the mutex before invoking any host callback. No host code runs under a
registry/model lock. Snapshot code and userdata remain protected by the session
fence until every callback returns.

Same-session object/callback mutations, unregister, destruction and another
dispatch return BUSY while in flight. Other sessions can operate and dispatch,
including reentrantly from a callback. Dispatch is serialized per session, not
process-wide; callbacks in different sessions may execute concurrently. The host
is responsible for thread safety of userdata shared across sessions.

API entry uses try_lock: brief contention with internal registry operations can
still return BUSY on any session. Callback execution does not hold that lock.
Dispatch completion reacquires the mutex with a blocking lock solely to clear
the fence reliably; this can wait for short internal operations, never callbacks.
There is no wait-for-dispatch drain API or event queue.

* Register requires callback code and userdata to remain valid until successful
  unregister or session destroy. NULL callbacks are rejected. Userdata is an opaque
  `uintptr_t`, never dereferenced by Rust.
* BUSY means **nothing was torn down**. Do not free userdata or unload code.
* Retry unregister/destroy from the owning orchestration thread after dispatch
  finishes. OK is the nonblocking drain fence: there are no in-flight callbacks
  for that registration/session, and none can subsequently start.
* Never spin waiting for same-session BUSY to clear inside a callback: that
  session stays fenced until the callback returns. Do not throw C++ exceptions
  or unwind across the ABI. Cross-session reentry is supported, but hosts must
  avoid cyclic callback/thread dependencies.
* Static linkage is the supported deployment model. Dynamic unloading is not
  assumed or qualified. The host must stop producers and finish teardown before
  releasing host resources. FAILED denotes poisoned internal state; no cleanup
  guarantee is made in that state. Rust allocation failure follows std behavior.

## Validation (run from this directory)

```sh
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo build
cc -std=c11 -Wall -Wextra -Werror -Iinclude tests/abi.c \
  target/debug/libnarwhal_host_core.a -lpthread -ldl -lm -o target/abi-pilot
./target/abi-pilot
```

The last command is the Linux static-link smoke test; platform linker flags may
differ. It actually creates a session/object, receives a C callback, unregisters,
checks no further callback, invalidates the object and destroys the session.
Its C callback also performs other-session operations and checks same-session
dispatch/mutation/teardown refusal.
Rust's single sequential contract test covers version/size/reserved rejection,
null callback, capacity at every bound, cross-session rejection, stale handles,
slot reuse, callback teardown, actual reentrant cross-session operations and
concurrent dispatch/drain BUSY behavior. During a blocked callback, another thread
can use a different session but cannot mutate or dispatch the active session.
One test intentionally shares the process registry to avoid parallel test races.

### Observed mutation evidence

Production `src/lib.rs` was mutated, tested, then restored (no test weakening):

1. Invert generation equality: RED, valid dispatch returned STALE (4 vs 0).
2. Remove callback slot removal in unregister: RED, repeated unregister returned
   OK instead of STALE (0 vs 4).
3. Bypass generation equality for nonzero generations: RED, stale-handle rejection
   fails. This directly exercises slot-reuse protection.

Review-fix mutations (executed against the snapshot/in-flight implementation):

4. Remove the shared in-flight guard: RED, concurrent unregister returns OK
   instead of BUSY (0 vs 5). Worker is released and joined before assertions.
5. Bypass generation equality for nonzero generations: RED, stale-handle rejection
   returns OK instead of STALE (0 vs 4).

Original producer code restored after each mutation. Final cargo test, fmt,
clippy and C static-link smoke results are reported with the handoff. No full
repository gate, host qualification or commit is part of this batch.

## Integration qualification

The Linux built-host pilot has passed default-off isolation, native registration
and scalar callbacks, explicit invalidation during factory-file replacement, and
normal-quit teardown. The runtime was built from the pinned Blender source; no
installed owner runtime or release asset was replaced. A real default-off trace
was rejected when enabled-pilot evidence was required. This does not qualify
Windows/macOS host integration, arbitrary callback plugins, general document
services, window-close GUI coverage, or Python-free application startup. Those
remain separate tasks. See `host/actual_host.rs` and `host/README.md`.
