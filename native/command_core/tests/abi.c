/* C witness: the header's layouts are what the Rust archive accepts. Every
 * record size is checked by the library, so a layout drift fails as MALFORMED. */
#include "command_core.h"
#include <stdio.h>
#include <string.h>

#define CHECK(c) do { if (!(c)) { fprintf(stderr, "FAILED %s:%d %s\n", __FILE__, __LINE__, #c); return 1; } } while (0)

_Static_assert(sizeof(NcSession) == 8, "session handle");
_Static_assert(sizeof(NcText) == 16, "text");
_Static_assert(sizeof(NcContext) == 136, "context");
_Static_assert(sizeof(NcSessionConfig) == 32, "config");
_Static_assert(sizeof(NcInput) == 80, "input");
_Static_assert(sizeof(NcEffectResult) == 56, "effect result");
_Static_assert(sizeof(NcReply) == 128, "reply");
_Static_assert(sizeof(NcClaim) == 72, "claim");
_Static_assert(sizeof(NcEffectNames) == 56, "effect names");

static char prompt[128], message[128];

static NcReply reply(void) {
    NcReply r;
    memset(&r, 0, sizeof r);
    r.version = NC_ABI_VERSION;
    r.size = sizeof r;
    r.prompt = (uint8_t *)prompt;
    r.prompt_capacity = sizeof prompt;
    r.message = (uint8_t *)message;
    r.message_capacity = sizeof message;
    return r;
}

int main(void) {
    CHECK(nc_abi_version() == NC_ABI_VERSION);
    NcSessionConfig config = {NC_ABI_VERSION, sizeof config, NC_COMMAND_POINT, 0, 41, NULL};
    NcReply r = reply();
    NcSessionResult created = nc_session_create(&config, &r);
    CHECK(created.status == NC_OK);
    CHECK(r.transition == NC_TRANSITION_PROMPT);
    CHECK(r.prompt_len == strlen("Location of point object:"));
    CHECK(memcmp(prompt, "Location of point object:", r.prompt_len) == 0);

    NcInput input;
    memset(&input, 0, sizeof input);
    input.version = NC_ABI_VERSION;
    input.size = sizeof input;
    input.request = 1;
    input.document_revision = 41;
    /* A typed coordinate is read in the supplied Front CPlane: (u, v) -> (u, 0, v). */
    const char *unit = "Millimeters", *typed = "3,5";
    NcContext front;
    memset(&front, 0, sizeof front);
    front.version = NC_ABI_VERSION;
    front.size = sizeof front;
    front.xaxis[0] = 1.0; front.yaxis[2] = 1.0; front.zaxis[1] = -1.0;
    front.origin[1] = 4.0;
    front.model_unit = (const uint8_t *)unit;
    front.model_unit_len = strlen(unit);
    input.kind = NC_INPUT_TEXT;
    input.text = (const uint8_t *)typed;
    input.text_len = strlen(typed);
    input.context = &front;
    r = reply();
    CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
    CHECK(r.transition == NC_TRANSITION_EFFECT && r.flags == 0 && r.reserved == 0);
    CHECK(r.effect_kind == NC_EFFECT_CREATE_POINT);
    CHECK(r.effect != 0 && r.effect_revision == 41);
    CHECK(r.point[0] == 3.0 && r.point[1] == 4.0 && r.point[2] == 5.0);

    NcClaim claim;
    memset(&claim, 0, sizeof claim);
    claim.version = NC_ABI_VERSION;
    claim.size = sizeof claim;
    claim.request = 1;
    claim.effect = r.effect;
    claim.document_revision = 41;
    CHECK(nc_session_claim(created.session, &claim) == NC_OK);
    CHECK(claim.effect_kind == NC_EFFECT_CREATE_POINT && claim.effect_revision == 41);
    CHECK(claim.point[0] == 3.0 && claim.point[1] == 4.0 && claim.point[2] == 5.0);
    CHECK(nc_session_claim(created.session, &claim) == NC_DUPLICATE);

    const char *label = "Point 2";
    NcEffectResult result;
    memset(&result, 0, sizeof result);
    result.version = NC_ABI_VERSION;
    result.size = sizeof result;
    result.request = 1;
    result.effect = r.effect;
    result.document_revision = 42;
    result.outcome = NC_OUTCOME_APPLIED;
    result.text = (const uint8_t *)label;
    result.text_len = strlen(label);
    r = reply();
    CHECK(nc_session_resolve(created.session, &result, &r) == NC_OK);
    CHECK(r.transition == NC_TRANSITION_DONE && r.document_revision == 42);
    CHECK(r.message_len == strlen("Created Point 2"));
    CHECK(memcmp(message, "Created Point 2", r.message_len) == 0);
    r = reply();
    CHECK(nc_session_resolve(created.session, &result, &r) == NC_DUPLICATE);
    CHECK(nc_session_destroy(created.session) == NC_OK);
    CHECK(nc_session_destroy(created.session) == NC_STALE);
    CHECK(nc_session_count() == 0);

    /* Delete (#234): a preselection becomes one DELETE_OBJECTS effect whose names
     * are read separately, NUL-separated, then resolved with the removed count. */
    NcText picked[2] = {{(const uint8_t *)"Box 01", 6}, {(const uint8_t *)"Curve 7", 7}};
    front.selection = picked;
    front.selection_len = 2;
    NcSessionConfig deleting = {NC_ABI_VERSION, sizeof deleting, NC_COMMAND_DELETE, 0, 7, &front};
    r = reply();
    created = nc_session_create(&deleting, &r);
    CHECK(created.status == NC_OK && r.transition == NC_TRANSITION_EFFECT);
    CHECK(r.effect_kind == NC_EFFECT_DELETE_OBJECTS && r.effect_revision == 7);
    char names[32];
    NcEffectNames query;
    memset(&query, 0, sizeof query);
    query.version = NC_ABI_VERSION;
    query.size = sizeof query;
    query.request = 0;
    query.effect = r.effect;
    query.names = (uint8_t *)names;
    query.names_capacity = sizeof names;
    CHECK(nc_session_effect_names(created.session, &query) == NC_OK);
    CHECK(query.count == 2 && query.names_len == 14 && memcmp(names, "Box 01\0Curve 7", 14) == 0);
    memset(&result, 0, sizeof result);
    result.version = NC_ABI_VERSION;
    result.size = sizeof result;
    result.request = 0;
    result.effect = r.effect;
    result.document_revision = 8;
    result.outcome = NC_OUTCOME_APPLIED;
    result.text = (const uint8_t *)"2";
    result.text_len = 1;
    r = reply();
    CHECK(nc_session_resolve(created.session, &result, &r) == NC_OK);
    CHECK(r.message_len == strlen("Deleted 2 object(s)"));
    CHECK(memcmp(message, "Deleted 2 object(s)", r.message_len) == 0);
    CHECK(nc_session_destroy(created.session) == NC_OK);
    CHECK(nc_session_count() == 0);
    puts("command-core C ABI witness: ok");
    return 0;
}
