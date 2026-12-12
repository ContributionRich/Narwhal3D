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
_Static_assert(sizeof(NcCatalogConfig) == 24, "catalog config");
_Static_assert(sizeof(NcCatalogEntry) == 96, "catalog entry");
_Static_assert(sizeof(NcCatalogAlias) == 64, "catalog alias");
_Static_assert(sizeof(NcControllerRequest) == 56, "controller request");
_Static_assert(sizeof(NcControllerOutcome) == 40, "controller outcome");
_Static_assert(sizeof(NcControllerAction) == 72, "controller action");
_Static_assert(sizeof(NcEffectPoints) == 48, "effect points");
_Static_assert(sizeof(NcSelectionObject) == 80, "selection object");
_Static_assert(sizeof(NcSelectionRequest) == 168, "selection request");

static char prompt[256], message[128]; /* Circle's prompt is 167 bytes */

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

    /* Catalog (#204): Move is native only once the adapter is reported enabled. */
    char key[32], cname[32], reason[64];
    NcCatalogEntry entry;
    memset(&entry, 0, sizeof entry);
    entry.version = NC_ABI_VERSION;
    entry.size = sizeof entry;
    entry.key = (uint8_t *)key;
    entry.key_capacity = sizeof key;
    entry.name = (uint8_t *)cname;
    entry.name_capacity = sizeof cname;
    entry.reason = (uint8_t *)reason;
    entry.reason_capacity = sizeof reason;
    CHECK(nc_catalog_count() == 194);
    CHECK(nc_catalog_resolve((const uint8_t *)"m", 1, &entry) == NC_OK);
    CHECK(entry.executor == NC_EXECUTOR_HOST && entry.key_len == 4 && memcmp(key, "move", 4) == 0);
    NcCatalogConfig cfg = {NC_ABI_VERSION, sizeof cfg, 1, 7,
                           {NC_PROVIDER_IMPORT, NC_PROVIDER_SURFACE, NC_PROVIDER_FILE, NC_PROVIDER_PRINT,
                            NC_PROVIDER_EXPORT, NC_PROVIDER_DISPLAY, NC_PROVIDER_LAYER, 0}};
    CHECK(nc_catalog_configure(&cfg) == NC_OK);
    CHECK(nc_catalog_resolve((const uint8_t *)"m", 1, &entry) == NC_OK);
    CHECK(entry.executor == NC_EXECUTOR_NATIVE && entry.command == NC_COMMAND_MOVE && entry.index == 33);
    CHECK(nc_catalog_resolve((const uint8_t *)"Torus", 5, &entry) == NC_OK);
    CHECK(entry.executor == NC_EXECUTOR_UNAVAILABLE && entry.provider == NC_PROVIDER_SOLID);
    CHECK(nc_catalog_resolve((const uint8_t *)"bxo", 3, &entry) == NC_NOT_FOUND);
    /* the module that did not load follows the reported ones */
    CHECK(nc_catalog_entry(193, &entry) == NC_OK && entry.name_len == 7 && memcmp(cname, "Pyramid", 7) == 0);
    CHECK(entry.executor == NC_EXECUTOR_UNAVAILABLE && entry.reason_len > 0);
    CHECK(nc_catalog_entry(194, &entry) == NC_NOT_FOUND);
    char options[32], amessage[96];
    NcCatalogAlias alias;
    memset(&alias, 0, sizeof alias);
    alias.version = NC_ABI_VERSION;
    alias.size = sizeof alias;
    alias.options = (uint8_t *)options;
    alias.options_capacity = sizeof options;
    alias.message = (uint8_t *)amessage;
    alias.message_capacity = sizeof amessage;
    CHECK(nc_catalog_alias((const uint8_t *)"zsa", 3, &alias) == NC_OK);
    CHECK(alias.implemented == 1 && alias.prefix == '\'' && alias.options_len == 12 && memcmp(options, "All Selected", 12) == 0);
    cfg.providers[7] = NC_PROVIDER_IMPORT; /* past provider_count: must be zero */
    CHECK(nc_catalog_configure(&cfg) == NC_MALFORMED);

    /* Controller (#206): "-Units" runs the command line, never the dialog. */
    char atext[96], akey[32];
    NcControllerAction act;
    memset(&act, 0, sizeof act);
    act.version = NC_ABI_VERSION;
    act.size = sizeof act;
    act.text = (uint8_t *)atext;
    act.text_capacity = sizeof atext;
    act.key = (uint8_t *)akey;
    act.key_capacity = sizeof akey;
    NcControllerRequest req = {NC_ABI_VERSION, sizeof req, NC_REQUEST_LINE, 0, 0, 0,
                               (const uint8_t *)"-Units", 6, NULL, 0};
    CHECK(nc_controller_begin(&req, &act) == NC_OK);
    CHECK(act.kind == NC_ACTION_CREATE && act.key_len == 5 && memcmp(akey, "units", 5) == 0);
    NcControllerOutcome ack = {NC_ABI_VERSION, sizeof ack, NC_OUTCOME_ACK, 0, 0, 0, NULL, 0};
    CHECK(nc_controller_report(&ack, &act) == NC_OK && act.kind == NC_ACTION_REPEAT);
    CHECK(nc_controller_report(&ack, &act) == NC_OK && act.kind == NC_ACTION_BEGIN);
    NcControllerOutcome step = {NC_ABI_VERSION, sizeof step, NC_OUTCOME_STEP, 1, 0, 0,
                                (const uint8_t *)"Units set", 9};
    CHECK(nc_controller_report(&step, &act) == NC_OK && act.kind == NC_ACTION_LOG);
    CHECK(act.text_len == 9 && memcmp(atext, "Units set", 9) == 0);
    CHECK(nc_controller_report(&ack, &act) == NC_OK && act.kind == NC_ACTION_CLEAR);
    CHECK(nc_controller_report(&ack, &act) == NC_OK && act.kind == NC_ACTION_DONE);
    CHECK(nc_controller_report(&ack, &act) == NC_STALE);
    /* Line (#219): two typed points become one CREATE_LINE effect whose points are
     * read separately; the claim's point is the start. */
    NcSessionConfig lining = {NC_ABI_VERSION, sizeof lining, NC_COMMAND_LINE, 0, 3, NULL};
    r = reply();
    created = nc_session_create(&lining, &r);
    CHECK(created.status == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    const char *ends[2] = {"1,2,3", "4,6,3"};
    for (int i = 0; i < 2; ++i) {
        memset(&input, 0, sizeof input);
        input.version = NC_ABI_VERSION;
        input.size = sizeof input;
        input.request = (uint64_t)i + 1;
        input.document_revision = 3;
        input.kind = NC_INPUT_TEXT;
        input.text = (const uint8_t *)ends[i];
        input.text_len = strlen(ends[i]);
        r = reply();
        CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
    }
    CHECK(r.transition == NC_TRANSITION_EFFECT && r.effect_kind == NC_EFFECT_CREATE_LINE);
    double ends_out[2][3];
    NcEffectPoints points;
    memset(&points, 0, sizeof points);
    points.version = NC_ABI_VERSION;
    points.size = sizeof points;
    points.request = 2;
    points.effect = r.effect;
    points.points = ends_out;
    points.points_capacity = 2;
    CHECK(nc_session_effect_points(created.session, &points) == NC_OK && points.count == 2);
    CHECK(ends_out[0][0] == 1.0 && ends_out[0][1] == 2.0 && ends_out[0][2] == 3.0);
    CHECK(ends_out[1][0] == 4.0 && ends_out[1][1] == 6.0 && ends_out[1][2] == 3.0);
    CHECK(nc_session_destroy(created.session) == NC_OK);
    CHECK(nc_session_count() == 0);
    /* Circle (#220): a centre and a typed radius become one CREATE_CIRCLE effect whose
     * points are {centre, frame x, frame y, {radius, 0, 0}}; the claim's point is the centre. */
    NcSessionConfig circling = {NC_ABI_VERSION, sizeof circling, NC_COMMAND_CIRCLE, 0, 5, NULL};
    r = reply();
    created = nc_session_create(&circling, &r);
    CHECK(created.status == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    const char *answers[2] = {"1,2,3", "2.5"};
    for (int i = 0; i < 2; ++i) {
        memset(&input, 0, sizeof input);
        input.version = NC_ABI_VERSION;
        input.size = sizeof input;
        input.request = (uint64_t)i + 1;
        input.document_revision = 5;
        input.kind = NC_INPUT_TEXT;
        input.text = (const uint8_t *)answers[i];
        input.text_len = strlen(answers[i]);
        r = reply();
        CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
    }
    CHECK(r.transition == NC_TRANSITION_EFFECT && r.effect_kind == NC_EFFECT_CREATE_CIRCLE);
    CHECK(r.point[0] == 1.0 && r.point[1] == 2.0 && r.point[2] == 3.0);
    double circle_out[4][3];
    memset(&points, 0, sizeof points);
    points.version = NC_ABI_VERSION;
    points.size = sizeof points;
    points.request = 2;
    points.effect = r.effect;
    points.points = circle_out;
    points.points_capacity = 4;
    CHECK(nc_session_effect_points(created.session, &points) == NC_OK && points.count == 4);
    CHECK(circle_out[0][0] == 1.0 && circle_out[0][1] == 2.0 && circle_out[0][2] == 3.0);
    CHECK(circle_out[1][0] == 1.0 && circle_out[2][1] == 1.0 && circle_out[3][0] == 2.5);
    CHECK(nc_session_destroy(created.session) == NC_OK);
    CHECK(nc_session_count() == 0);

    /* Cylinder (#488): base, Diameter=10 -> r=5, end height 10 -> CREATE_CYLINDER. */
    NcSessionConfig cyl = {NC_ABI_VERSION, sizeof cyl, NC_COMMAND_CYLINDER, 0, 6, NULL};
    r = reply();
    created = nc_session_create(&cyl, &r);
    CHECK(created.status == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    const char *cyl_answers[4] = {"0,0,0", "Diameter", "10", "10"};
    for (int i = 0; i < 4; ++i) {
        memset(&input, 0, sizeof input);
        input.version = NC_ABI_VERSION;
        input.size = sizeof input;
        input.request = (uint64_t)i + 1;
        input.document_revision = 6;
        input.kind = NC_INPUT_TEXT;
        input.text = (const uint8_t *)cyl_answers[i];
        input.text_len = strlen(cyl_answers[i]);
        r = reply();
        CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
    }
    CHECK(r.transition == NC_TRANSITION_EFFECT && r.effect_kind == NC_EFFECT_CREATE_CYLINDER);
    CHECK(r.point[0] == 0.0 && r.point[1] == 0.0 && r.point[2] == 0.0);
    double cyl_out[4][3];
    memset(&points, 0, sizeof points);
    points.version = NC_ABI_VERSION;
    points.size = sizeof points;
    points.request = 4;
    points.effect = r.effect;
    points.points = cyl_out;
    points.points_capacity = 4;
    CHECK(nc_session_effect_points(created.session, &points) == NC_OK && points.count == 4);
    CHECK(cyl_out[0][0] == 0.0 && cyl_out[0][1] == 0.0 && cyl_out[0][2] == 0.0);
    CHECK(cyl_out[1][0] == 1.0 && cyl_out[2][1] == 1.0);
    CHECK(cyl_out[3][0] == 5.0 && cyl_out[3][1] == 10.0);
    CHECK(nc_session_set_cylinder_sticky(created.session, 2.0, 2.0) == NC_BUSY);
    CHECK(nc_session_destroy(created.session) == NC_OK);
    CHECK(nc_session_count() == 0);

    /* Cylinder per-session sticky (#488): host supplies (3.0, 7.0); Enter uses them. */
    r = reply();
    created = nc_session_create(&cyl, &r);
    CHECK(created.status == NC_OK);
    CHECK(nc_session_set_cylinder_sticky(created.session, 0.0, 7.0) == NC_MALFORMED);
    CHECK(nc_session_set_cylinder_sticky(created.session, 3.0, 7.0) == NC_OK);
    memset(&input, 0, sizeof input);
    input.version = NC_ABI_VERSION;
    input.size = sizeof input;
    input.request = 1;
    input.document_revision = 6;
    input.kind = NC_INPUT_TEXT;
    input.text = (const uint8_t *)"0,0,0";
    input.text_len = 5;
    r = reply();
    CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
    for (uint64_t req = 2; req <= 3; ++req) {
        memset(&input, 0, sizeof input);
        input.version = NC_ABI_VERSION;
        input.size = sizeof input;
        input.request = req;
        input.document_revision = 6;
        input.kind = NC_INPUT_ENTER;
        r = reply();
        CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
    }
    CHECK(r.transition == NC_TRANSITION_EFFECT && r.effect_kind == NC_EFFECT_CREATE_CYLINDER);
    memset(&points, 0, sizeof points);
    points.version = NC_ABI_VERSION;
    points.size = sizeof points;
    points.request = 3;
    points.effect = r.effect;
    points.points = cyl_out;
    points.points_capacity = 4;
    CHECK(nc_session_effect_points(created.session, &points) == NC_OK && points.count == 4);
    CHECK(cyl_out[3][0] == 3.0 && cyl_out[3][1] == 7.0);
    CHECK(nc_session_destroy(created.session) == NC_OK);
    CHECK(nc_session_count() == 0);

    /* Selection (#223): SelAll takes the visible line, never the hidden one. */
    NcSelectionObject objs[2] = {{(const uint8_t *)"L1", 2, NC_OBJECT_CURVE, 0, 0, 0, NULL, 0, NULL, 0, NULL, 0},
                                 {(const uint8_t *)"H", 1, NC_OBJECT_CURVE, NC_OBJECT_HIDDEN, 0, 0, NULL, 0, NULL, 0, NULL, 0}};
    uint32_t rows[2];
    NcSelectionRequest sel;
    memset(&sel, 0, sizeof sel);
    sel.version = NC_ABI_VERSION;
    sel.size = sizeof sel;
    sel.command = NC_SELECT_ALL;
    sel.objects = objs;
    sel.object_count = 2;
    sel.rows = rows;
    sel.rows_capacity = 2;
    CHECK(nc_selection_compute(&sel) == NC_OK && sel.rows_len == 1 && rows[0] == 0);
    CHECK(sel.apply == NC_APPLY_VIEWPORT);
    puts("command-core C ABI witness: ok");
    return 0;
}
