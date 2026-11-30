#include "host_core.h"
#include <assert.h>
_Static_assert(sizeof(NhConfig) == 16, "config ABI");
_Static_assert(sizeof(NhEvent) == 32, "event ABI");
_Static_assert(sizeof(NhSessionHandle) == 8, "handle ABI");
static unsigned calls;
static NhSessionHandle own_session, other_session;
static NhCallbackHandle own_callback;
static void receive(uintptr_t data, NhEvent event) {
    assert(data == 19 && event.payload == 81);
    ++calls;
    NhObjectResult other = nh_object_create(other_session);
    assert(other.status == NH_OK);
    NhEvent forwarded = event;
    forwarded.object = other.handle;
    assert(nh_dispatch(other_session, forwarded) == NH_OK);
    assert(nh_object_invalidate(other_session, other.handle) == NH_OK);
    assert(nh_object_create(own_session).status == NH_BUSY);
    assert(nh_object_invalidate(own_session, event.object) == NH_BUSY);
    assert(nh_dispatch(own_session, event) == NH_BUSY);
    assert(nh_callback_unregister(own_session, own_callback) == NH_BUSY);
    assert(nh_session_destroy(own_session) == NH_BUSY);
}
int main(void) {
    NhConfig config = {NH_ABI_VERSION, sizeof(NhConfig), 0};
    NhSessionResult s = nh_session_create(config);
    assert(s.status == NH_OK);
    own_session = s.handle;
    NhSessionResult other = nh_session_create(config);
    assert(other.status == NH_OK);
    other_session = other.handle;
    NhObjectResult o = nh_object_create(s.handle);
    assert(o.status == NH_OK);
    NhCallbackResult c = nh_callback_register(s.handle, receive, 19);
    assert(c.status == NH_OK);
    own_callback = c.handle;
    NhEvent event = {NH_ABI_VERSION, sizeof(NhEvent), o.handle, 1, 0, 81};
    assert(nh_dispatch(s.handle, event) == NH_OK && calls == 1);
    assert(nh_callback_unregister(s.handle, c.handle) == NH_OK);
    assert(nh_dispatch(s.handle, event) == NH_OK && calls == 1);
    assert(nh_object_invalidate(s.handle, o.handle) == NH_OK);
    assert(nh_dispatch(s.handle, event) == NH_STALE);
    assert(nh_session_destroy(s.handle) == NH_OK);
    assert(nh_session_destroy(other_session) == NH_OK);
}
