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
_Static_assert(sizeof(NcThresholdRequest) == 104, "threshold request");
_Static_assert(sizeof(NcPolygonState) == 80, "polygon state");
_Static_assert(sizeof(NcBevelState) == 80, "bevel state");
_Static_assert(sizeof(NcExtrudeState) == 96, "extrude state");
_Static_assert(sizeof(NcLoftState) == 80, "loft state");
_Static_assert(sizeof(NcPipeState) == 88, "pipe state");
_Static_assert(sizeof(NcRevolveState) == 112, "revolve state");
_Static_assert(sizeof(NcArrayState) == 112, "array state");
_Static_assert(sizeof(NcArrayPolarState) == 88, "array polar state");
_Static_assert(sizeof(NcArrayLinearState) == 80, "array linear state");
_Static_assert(sizeof(NcCurveInput) == 96, "curve input");
_Static_assert(sizeof(NcEffectCurve) == 104, "effect curve");
_Static_assert(sizeof(NcDivideState) == 64, "divide state");
_Static_assert(sizeof(NcCrvDeviationInterval) == 256, "crv deviation interval");
_Static_assert(sizeof(NcCrvDeviationState) == 96, "crv deviation state");
_Static_assert(sizeof(NcModePlanRequest) == 88, "mode plan request");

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
    /* Existing command IDs stay fixed; the only added effect IDs are Scale's 13/14. */
    const unsigned commands[] = {NC_COMMAND_POINT, NC_COMMAND_DELETE, NC_COMMAND_HIDE,
        NC_COMMAND_LOCK, NC_COMMAND_SHOW, NC_COMMAND_UNLOCK, NC_COMMAND_MOVE,
        NC_COMMAND_LINE, NC_COMMAND_COPY, NC_COMMAND_ROTATE, NC_COMMAND_SCALE,
        NC_COMMAND_MIRROR, NC_COMMAND_CIRCLE};
    const unsigned effects[] = {NC_EFFECT_CREATE_POINT, NC_EFFECT_DELETE_OBJECTS,
        NC_EFFECT_HIDE_OBJECTS, NC_EFFECT_LOCK_OBJECTS, NC_EFFECT_SHOW_HIDDEN,
        NC_EFFECT_UNLOCK_LOCKED, NC_EFFECT_TRANSLATE_OBJECTS, NC_EFFECT_CREATE_LINE,
        NC_EFFECT_COPY_OBJECTS, NC_EFFECT_TRANSFORM_OBJECTS, NC_EFFECT_COPY_TRANSFORMED,
        NC_EFFECT_CREATE_CIRCLE, NC_EFFECT_RIGID_TRANSFORM_OBJECTS, NC_EFFECT_COPY_RIGID_TRANSFORMED};
    for (unsigned i = 0; i < sizeof commands / sizeof commands[0]; ++i) CHECK(commands[i] == i + 1);
    for (unsigned i = 0; i < sizeof effects / sizeof effects[0]; ++i) CHECK(effects[i] == i + 1);
    CHECK(nc_abi_version() == NC_ABI_VERSION);
    NcSessionConfig config = {NC_ABI_VERSION, sizeof config, NC_COMMAND_POINT, 0, 41, NULL};
    NcReply r = reply();
    NcSessionResult created = nc_session_create(&config, &r);
    CHECK(created.status == NC_OK);
    CHECK(r.transition == NC_TRANSITION_PROMPT);
    CHECK(r.prompt_len == strlen("Location of point object:"));
    CHECK(memcmp(prompt, "Location of point object:", r.prompt_len) == 0);

    /* Exact curve input: a malformed record is refused by name; a valid one is refused by a
     * session that does not ask for curves; neither changes the session. */
    {
        const double knots[] = {0.0, 1.0}, cvs[] = {0.0, 0.0, 0.0, 1.0, 3.0, 4.0, 0.0, 1.0};
        const char *curve_name = "Line 1";
        NcCurveInput c;
        memset(&c, 0, sizeof c);
        c.version = NC_ABI_VERSION; c.size = sizeof c; c.request = 1; c.document_revision = 41;
        c.kind = NC_INPUT_NURBS_CURVE; c.degree = 1;
        c.name = (const uint8_t *)curve_name; c.name_len = strlen(curve_name);
        c.knots = knots; c.knot_count = 1; c.cvs = cvs; c.cv_count = 2;
        r = reply();
        CHECK(nc_session_feed_curve(created.session, &c, &r) == NC_MALFORMED);
        const char *why = "curve Line 1: knot count is not control points + degree - 1";
        CHECK(r.message_len == strlen(why) && memcmp(message, why, r.message_len) == 0);
        c.knot_count = 2;
        r = reply();
        CHECK(nc_session_feed_curve(created.session, &c, &r) == NC_UNSUPPORTED);
        c.kind = NC_INPUT_TEXT;
        CHECK(nc_session_feed_curve(created.session, &c, &r) == NC_MALFORMED);
    }

    /* Curve output: the idle session's preview has no curves; an index past them is refused. */
    {
        NcEffectCurve e;
        memset(&e, 0, sizeof e);
        e.version = NC_ABI_VERSION; e.size = sizeof e; e.index = NC_OUT_CURVE_COUNT_ONLY;
        e.count = 9;
        CHECK(nc_session_effect_curve(created.session, &e) == NC_OK && e.count == 0);
        e.index = 0;
        CHECK(nc_session_effect_curve(created.session, &e) == NC_MALFORMED);
        e.request = 1; e.effect = 1;
        CHECK(nc_session_effect_curve(created.session, &e) == NC_STALE);
    }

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
    CHECK(nc_catalog_count() == 225);
    CHECK(nc_catalog_count() == 201);
    CHECK(nc_catalog_resolve((const uint8_t *)"m", 1, &entry) == NC_OK);
    CHECK(entry.executor == NC_EXECUTOR_HOST && entry.key_len == 4 && memcmp(key, "move", 4) == 0);
    NcCatalogConfig cfg = {NC_ABI_VERSION, sizeof cfg, 1, 7,
                           {NC_PROVIDER_IMPORT, NC_PROVIDER_SURFACE, NC_PROVIDER_FILE, NC_PROVIDER_PRINT,
                            NC_PROVIDER_EXPORT, NC_PROVIDER_DISPLAY, NC_PROVIDER_LAYER, 0}};
    CHECK(nc_catalog_configure(&cfg) == NC_OK);
    CHECK(nc_catalog_resolve((const uint8_t *)"m", 1, &entry) == NC_OK);
    CHECK(entry.executor == NC_EXECUTOR_NATIVE && entry.command == NC_COMMAND_MOVE && entry.index == 34);
    CHECK(nc_catalog_resolve((const uint8_t *)"Torus", 5, &entry) == NC_OK);
    CHECK(entry.executor == NC_EXECUTOR_UNAVAILABLE && entry.provider == NC_PROVIDER_SOLID);
    CHECK(nc_catalog_resolve((const uint8_t *)"bxo", 3, &entry) == NC_NOT_FOUND);
    /* the module that did not load follows the reported ones */
    CHECK(nc_catalog_entry(224, &entry) == NC_OK && entry.name_len == 16 && memcmp(cname, "TruncatedPyramid", 16) == 0);
    CHECK(entry.executor == NC_EXECUTOR_UNAVAILABLE && entry.reason_len > 0);
    CHECK(nc_catalog_entry(225, &entry) == NC_NOT_FOUND);
    CHECK(nc_catalog_entry(200, &entry) == NC_OK && entry.name_len == 16 && memcmp(cname, "TruncatedPyramid", 16) == 0);
    CHECK(entry.executor == NC_EXECUTOR_UNAVAILABLE && entry.reason_len > 0);
    CHECK(nc_catalog_entry(201, &entry) == NC_NOT_FOUND);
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
    /* Box (#487): corner, typed length/width with negative cursor side, and Enter at height
     * (taking width 4, not length 10) become one CREATE_BOX effect with 7 points:
     * {corner1, corner2, {height, 0, 0}, plane.origin, plane.x, plane.y, plane.z}. */
    NcSessionConfig boxing = {NC_ABI_VERSION, sizeof boxing, NC_COMMAND_BOX, 0, 5, NULL};
    r = reply();
    created = nc_session_create(&boxing, &r);
    CHECK(created.status == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    const char *box_c1 = "0,0,0", *box_len = "10", *box_wid = "4";
    memset(&input, 0, sizeof input);
    input.version = NC_ABI_VERSION;
    input.size = sizeof input;
    input.request = 1;
    input.document_revision = 5;
    input.kind = NC_INPUT_TEXT;
    input.text = (const uint8_t *)box_c1;
    input.text_len = strlen(box_c1);
    r = reply();
    CHECK(nc_session_feed(created.session, &input, &r) == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    memset(&input, 0, sizeof input);
    input.version = NC_ABI_VERSION;
    input.size = sizeof input;
    input.request = 2;
    input.document_revision = 5;
    input.kind = NC_INPUT_TEXT_CURSOR;
    input.point[0] = -5.0; input.point[1] = -5.0; input.point[2] = 0.0;
    input.text = (const uint8_t *)box_len;
    input.text_len = strlen(box_len);
    r = reply();
    CHECK(nc_session_feed(created.session, &input, &r) == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    CHECK(r.prompt_len == strlen("Width. Press Enter to use length:"));
    CHECK(memcmp(prompt, "Width. Press Enter to use length:", r.prompt_len) == 0);
    input.request = 3;
    input.text = (const uint8_t *)box_wid;
    input.text_len = strlen(box_wid);
    r = reply();
    CHECK(nc_session_feed(created.session, &input, &r) == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    CHECK(r.prompt_len == strlen("Height. Press Enter to use width:"));
    CHECK(memcmp(prompt, "Height. Press Enter to use width:", r.prompt_len) == 0);
    memset(&input, 0, sizeof input);
    input.version = NC_ABI_VERSION;
    input.size = sizeof input;
    input.request = 4;
    input.document_revision = 5;
    input.kind = NC_INPUT_ENTER;
    r = reply();
    CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
    CHECK(r.transition == NC_TRANSITION_EFFECT && r.effect_kind == NC_EFFECT_CREATE_BOX);
    CHECK(r.point[0] == 0.0 && r.point[1] == 0.0 && r.point[2] == 0.0);
    double box_out[7][3];
    memset(&points, 0, sizeof points);
    points.version = NC_ABI_VERSION;
    points.size = sizeof points;
    points.request = 4;
    points.effect = r.effect;
    points.points = box_out;
    points.points_capacity = 7;
    CHECK(nc_session_effect_points(created.session, &points) == NC_OK && points.count == 7);
    CHECK(box_out[0][0] == 0.0 && box_out[0][1] == 0.0 && box_out[0][2] == 0.0);
    CHECK(box_out[1][0] == -10.0 && box_out[1][1] == -4.0 && box_out[1][2] == 0.0);
    CHECK(box_out[2][0] == 4.0 && box_out[2][1] == 0.0 && box_out[2][2] == 0.0);
    CHECK(box_out[3][0] == 0.0 && box_out[3][1] == 0.0 && box_out[3][2] == 0.0);
    CHECK(box_out[4][0] == 1.0 && box_out[5][1] == 1.0 && box_out[6][2] == 1.0);
    CHECK(nc_session_destroy(created.session) == NC_OK);
    CHECK(nc_session_count() == 0);

    /* BooleanDifference (#228): two sets become NC_EFFECT_BOOLEAN_DIFFERENCE with
     * point[] = {target_count, delete_input, delete_cutters} and names = targets + cutters. */
    NcText target_sel[1] = {{(const uint8_t *)"Box1", 4}};
    NcContext target_ctx = {NC_ABI_VERSION, sizeof target_ctx,
                            {0, 0, 0}, {1, 0, 0}, {0, 1, 0}, {0, 0, 1},
                            (const uint8_t *)"Millimeters", 11, target_sel, 1};
    NcSessionConfig bdiff = {NC_ABI_VERSION, sizeof bdiff, NC_COMMAND_BOOLEAN_DIFFERENCE, 0, 7, &target_ctx};
    r = reply();
    created = nc_session_create(&bdiff, &r);
    CHECK(created.status == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    CHECK((r.flags & NC_REPLY_CLEAR_SELECTION) != 0);
    NcText cutter_sel[1] = {{(const uint8_t *)"Cyl1", 4}};
    NcContext cutter_ctx = {NC_ABI_VERSION, sizeof cutter_ctx,
                            {0, 0, 0}, {1, 0, 0}, {0, 1, 0}, {0, 0, 1},
                            (const uint8_t *)"Millimeters", 11, cutter_sel, 1};
    memset(&input, 0, sizeof input);
    input.version = NC_ABI_VERSION;
    input.size = sizeof input;
    input.request = 1;
    input.document_revision = 7;
    input.kind = NC_INPUT_ENTER;
    input.context = &cutter_ctx;
    r = reply();
    CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
    CHECK(r.transition == NC_TRANSITION_EFFECT && r.effect_kind == NC_EFFECT_BOOLEAN_DIFFERENCE);
    CHECK(r.point[0] == 1.0 && r.point[1] == 1.0 && r.point[2] == 0.0);
    uint8_t bool_names_buf[32];
    NcEffectNames bool_names;
    memset(&bool_names, 0, sizeof bool_names);
    bool_names.version = NC_ABI_VERSION;
    bool_names.size = sizeof bool_names;
    bool_names.request = 1;
    bool_names.effect = r.effect;
    bool_names.names = bool_names_buf;
    bool_names.names_capacity = sizeof bool_names_buf;
    CHECK(nc_session_effect_names(created.session, &bool_names) == NC_OK && bool_names.count == 2);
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
    /* Arc (#322): Center, Start, 90 deg becomes one CREATE_ARC effect whose points are
     * {start, on_arc, end}; preview_points reads the collected world points before finish. */
    NcSessionConfig arcing = {NC_ABI_VERSION, sizeof arcing, NC_COMMAND_ARC, 0, 5, NULL};
    r = reply();
    created = nc_session_create(&arcing, &r);
    CHECK(created.status == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    const char *arc_inputs[3] = {"1,1,0", "4,1,0", "90"};
    for (int i = 0; i < 3; ++i) {
        memset(&input, 0, sizeof input);
        input.version = NC_ABI_VERSION;
        input.size = sizeof input;
        input.request = (uint64_t)i + 1;
        input.document_revision = 5;
        input.kind = NC_INPUT_TEXT;
        input.text = (const uint8_t *)arc_inputs[i];
        input.text_len = strlen(arc_inputs[i]);
        r = reply();
        CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
        if (i == 1) {
            double preview_out[2][3];
            memset(&points, 0, sizeof points);
            points.version = NC_ABI_VERSION;
            points.size = sizeof points;
            points.points = preview_out;
            points.points_capacity = 2;
            CHECK(nc_session_preview_points(created.session, &points) == NC_OK && points.count == 2);
            CHECK(preview_out[0][0] == 1.0 && preview_out[1][0] == 4.0);
        }
    }
    CHECK(r.transition == NC_TRANSITION_EFFECT && r.effect_kind == NC_EFFECT_CREATE_ARC);
    CHECK(r.point[0] == 4.0 && r.point[1] == 1.0 && r.point[2] == 0.0);
    double arc_out[3][3];
    memset(&points, 0, sizeof points);
    points.version = NC_ABI_VERSION;
    points.size = sizeof points;
    points.request = 3;
    points.effect = r.effect;
    points.points = arc_out;
    points.points_capacity = 3;
    CHECK(nc_session_effect_points(created.session, &points) == NC_OK && points.count == 3);
    CHECK(arc_out[0][0] == 4.0 && arc_out[0][1] == 1.0);
    CHECK(arc_out[2][0] > 0.999999 && arc_out[2][0] < 1.000001 && arc_out[2][1] > 3.999999 && arc_out[2][1] < 4.000001);
    CHECK(nc_session_destroy(created.session) == NC_OK);
    CHECK(nc_session_count() == 0);

    /* Ellipse (#323): center + two axis ends become one CREATE_ELLIPSE effect whose
     * points are {center, axis1, axis2}; nc_session_preview_points reports picks along the way. */
    NcSessionConfig ellipsing = {NC_ABI_VERSION, sizeof ellipsing, NC_COMMAND_ELLIPSE, 0, 7, NULL};
    r = reply();
    created = nc_session_create(&ellipsing, &r);
    CHECK(created.status == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    const char *ellipse_answers[3] = {"1,1,0", "4,1,0", "2,5,0"};
    for (int i = 0; i < 3; ++i) {
        memset(&input, 0, sizeof input);
        input.version = NC_ABI_VERSION;
        input.size = sizeof input;
        input.request = (uint64_t)i + 1;
        input.document_revision = 7;
        input.kind = NC_INPUT_TEXT;
        input.text = (const uint8_t *)ellipse_answers[i];
        input.text_len = strlen(ellipse_answers[i]);
        r = reply();
        CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
        if (i == 1) {
            double collected[3][3];
            memset(&points, 0, sizeof points);
            points.version = NC_ABI_VERSION;
            points.size = sizeof points;
            points.points = collected;
            points.points_capacity = 3;
            CHECK(nc_session_preview_points(created.session, &points) == NC_OK && points.count == 2);
            CHECK(collected[0][0] == 1.0 && collected[1][0] == 4.0);
        }
    }
    CHECK(r.transition == NC_TRANSITION_EFFECT && r.effect_kind == NC_EFFECT_CREATE_ELLIPSE);
    CHECK(r.point[0] == 1.0 && r.point[1] == 1.0 && r.point[2] == 0.0);
    double ellipse_out[3][3];
    memset(&points, 0, sizeof points);
    points.version = NC_ABI_VERSION;
    points.size = sizeof points;
    points.request = 3;
    points.effect = r.effect;
    points.points = ellipse_out;
    points.points_capacity = 3;
    CHECK(nc_session_effect_points(created.session, &points) == NC_OK && points.count == 3);
    CHECK(ellipse_out[0][0] == 1.0 && ellipse_out[1][0] == 4.0 && ellipse_out[2][0] == 1.0 && ellipse_out[2][1] == 5.0);
    CHECK(nc_session_destroy(created.session) == NC_OK);
    CHECK(nc_session_count() == 0);

    /* ExtrudeCrv (#229): curve name + scalar distance become one EXTRUDE_CRV effect
     * carrying operand names and {{distance, flags, 0}, direction}. */
    NcSessionConfig extruding = {NC_ABI_VERSION, sizeof extruding, NC_COMMAND_EXTRUDE_CRV, 0, 9, NULL};
    r = reply();
    created = nc_session_create(&extruding, &r);
    CHECK(created.status == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    const char *ext_answers[2] = {"Prof", "5"};
    for (int i = 0; i < 2; ++i) {
        memset(&input, 0, sizeof input);
        input.version = NC_ABI_VERSION;
        input.size = sizeof input;
        input.request = (uint64_t)i + 1;
        input.document_revision = 9;
        input.kind = NC_INPUT_TEXT;
        input.text = (const uint8_t *)ext_answers[i];
        input.text_len = strlen(ext_answers[i]);
        r = reply();
        CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
    }
    CHECK(r.transition == NC_TRANSITION_EFFECT && r.effect_kind == NC_EFFECT_EXTRUDE_CRV);
    CHECK(r.point[0] == 5.0 && r.point[1] == (double)NC_EXTRUDE_SOLID && r.point[2] == 0.0);
    memset(&query, 0, sizeof query);
    query.version = NC_ABI_VERSION;
    query.size = sizeof query;
    query.request = 2;
    query.effect = r.effect;
    query.names = (uint8_t *)names;
    query.names_capacity = sizeof names;
    CHECK(nc_session_effect_names(created.session, &query) == NC_OK);
    CHECK(query.count == 1 && query.names_len == 4 && memcmp(names, "Prof", 4) == 0);
    double ext_out[2][3];
    memset(&points, 0, sizeof points);
    points.version = NC_ABI_VERSION;
    points.size = sizeof points;
    points.request = 2;
    points.effect = r.effect;
    points.points = ext_out;
    points.points_capacity = 2;
    CHECK(nc_session_effect_points(created.session, &points) == NC_OK && points.count == 2);
    CHECK(ext_out[0][0] == 5.0 && ext_out[0][1] == (double)NC_EXTRUDE_SOLID);
    CHECK(ext_out[1][0] == 0.0 && ext_out[1][1] == 0.0 && ext_out[1][2] == 1.0);
    NcExtrudeState estate;
    memset(&estate, 0, sizeof estate);
    estate.version = NC_ABI_VERSION;
    estate.size = sizeof estate;
    estate.names = (uint8_t *)names;
    estate.names_capacity = sizeof names;
    CHECK(nc_session_extrude_state(created.session, &estate) == NC_OK);
    CHECK(estate.flags == NC_EXTRUDE_SOLID && estate.step_count == 2 && estate.direction_index == 0);
    CHECK(estate.name_count == 1 && estate.names_len == 4 && estate.point_count == 0);
    CHECK(nc_session_destroy(created.session) == NC_OK);
    CHECK(nc_session_count() == 0);

    /* Loft (#230): a typed name the host does not find is refused and the prompt stays open. */
    NcSessionConfig lofting = {NC_ABI_VERSION, sizeof lofting, NC_COMMAND_LOFT, 0, 9, NULL};
    r = reply();
    created = nc_session_create(&lofting, &r);
    CHECK(created.status == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    memset(&input, 0, sizeof input);
    input.version = NC_ABI_VERSION;
    input.size = sizeof input;
    input.request = 1;
    input.document_revision = 9;
    input.kind = NC_INPUT_TEXT;
    input.text = (const uint8_t *)"Gone";
    input.text_len = 4;
    r = reply();
    CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
    NcLoftState loft_state;
    memset(&loft_state, 0, sizeof loft_state);
    loft_state.version = NC_ABI_VERSION;
    loft_state.size = sizeof loft_state;
    loft_state.names = (uint8_t *)names;
    loft_state.names_capacity = sizeof names;
    CHECK(nc_session_loft_state(created.session, &loft_state) == NC_OK);
    CHECK(loft_state.step == 0 && loft_state.flags == 0 && loft_state.style == 0);
    CHECK(loft_state.name_count == 1 && loft_state.names_len == 4 && memcmp(names, "Gone", 4) == 0);
    CHECK(nc_session_destroy(created.session) == NC_OK);
    CHECK(nc_session_count() == 0);

    /* Rectangle (#320): two opposite corners become one CREATE_RECTANGLE effect whose
     * points are the four ordered world corners; the claim's point is c0. */
    NcSessionConfig recting = {NC_ABI_VERSION, sizeof recting, NC_COMMAND_RECTANGLE, 0, 6, NULL};
    r = reply();
    created = nc_session_create(&recting, &r);
    CHECK(created.status == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    NcRectangleState rstate;
    memset(&rstate, 0, sizeof rstate);
    rstate.version = NC_ABI_VERSION;
    rstate.size = sizeof rstate;
    CHECK(nc_session_rectangle_state(created.session, &rstate) == NC_OK);
    CHECK(rstate.mode == NC_RECT_MODE_DEFAULT && rstate.step == NC_RECT_STEP_FIRST_CORNER);
    CHECK(rstate.point_count == 0 && (rstate.flags & NC_RECT_FLAG_PERMITS_ORTHO) != 0);
    const char *rect_answers[2] = {"0,0,0", "10,6,0"};
    for (int i = 0; i < 2; ++i) {
        memset(&input, 0, sizeof input);
        input.version = NC_ABI_VERSION;
        input.size = sizeof input;
        input.request = (uint64_t)i + 1;
        input.document_revision = 6;
        input.kind = NC_INPUT_TEXT;
        input.text = (const uint8_t *)rect_answers[i];
        input.text_len = strlen(rect_answers[i]);
        r = reply();
        CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
    }
    CHECK(r.transition == NC_TRANSITION_EFFECT && r.effect_kind == NC_EFFECT_CREATE_RECTANGLE);
    CHECK(r.point[0] == 0.0 && r.point[1] == 0.0 && r.point[2] == 0.0);
    double rect_out[4][3];
    memset(&points, 0, sizeof points);
    points.version = NC_ABI_VERSION;
    points.size = sizeof points;
    points.request = 2;
    points.effect = r.effect;
    points.points = rect_out;
    points.points_capacity = 4;
    CHECK(nc_session_effect_points(created.session, &points) == NC_OK && points.count == 4);
    CHECK(rect_out[0][0] == 0.0 && rect_out[0][1] == 0.0 && rect_out[0][2] == 0.0);
    CHECK(rect_out[1][0] == 10.0 && rect_out[1][1] == 0.0 && rect_out[1][2] == 0.0);
    CHECK(rect_out[2][0] == 10.0 && rect_out[2][1] == 6.0 && rect_out[2][2] == 0.0);
    CHECK(rect_out[3][0] == 0.0 && rect_out[3][1] == 6.0 && rect_out[3][2] == 0.0);
    CHECK(nc_session_destroy(created.session) == NC_OK);
    CHECK(nc_session_count() == 0);

    /* Plane (#713): the same two corners become one CREATE_PLANAR_SURFACE effect (the
     * four ordered world corners of the boundary), and APPLIED reports the exact area. */
    NcSessionConfig planing = {NC_ABI_VERSION, sizeof planing, NC_COMMAND_PLANE, 0, 6, NULL};
    r = reply();
    created = nc_session_create(&planing, &r);
    CHECK(created.status == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    CHECK(r.prompt_len == strlen("First corner of plane ( 3Point  EdgeMidpoint  Vertical  Center  AroundCurve ):"));
    CHECK(memcmp(prompt, "First corner of plane ( 3Point  EdgeMidpoint  Vertical  Center  AroundCurve ):", r.prompt_len) == 0);
    memset(&rstate, 0, sizeof rstate);
    rstate.version = NC_ABI_VERSION;
    rstate.size = sizeof rstate;
    CHECK(nc_session_rectangle_state(created.session, &rstate) == NC_OK);
    CHECK(rstate.mode == NC_RECT_MODE_DEFAULT && rstate.step == NC_RECT_STEP_FIRST_CORNER);
    for (int i = 0; i < 2; ++i) {
        memset(&input, 0, sizeof input);
        input.version = NC_ABI_VERSION;
        input.size = sizeof input;
        input.request = (uint64_t)i + 1;
        input.document_revision = 6;
        input.kind = NC_INPUT_TEXT;
        input.text = (const uint8_t *)rect_answers[i];
        input.text_len = strlen(rect_answers[i]);
        r = reply();
        CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
    }
    CHECK(r.transition == NC_TRANSITION_EFFECT && r.effect_kind == NC_EFFECT_CREATE_PLANAR_SURFACE);
    memset(&points, 0, sizeof points);
    points.version = NC_ABI_VERSION;
    points.size = sizeof points;
    points.request = 2;
    points.effect = r.effect;
    points.points = rect_out;
    points.points_capacity = 4;
    CHECK(nc_session_effect_points(created.session, &points) == NC_OK && points.count == 4);
    CHECK(rect_out[2][0] == 10.0 && rect_out[2][1] == 6.0 && rect_out[3][1] == 6.0);
    CHECK(nc_session_destroy(created.session) == NC_OK);
    CHECK(nc_session_count() == 0);

    /* Rectangle AroundCurve (#564): the whole step list is reported, and the centre is a
     * host-snapped NC_INPUT_CURVE_POINT (point on the curve, tangent "x,y,z" in text). */
    r = reply();
    created = nc_session_create(&recting, &r);
    CHECK(created.status == NC_OK);
    const char *around[3] = {"AroundCurve", "ZLine 1", "0,0,1"};
    for (int i = 0; i < 3; ++i) {
        memset(&input, 0, sizeof input);
        input.version = NC_ABI_VERSION;
        input.size = sizeof input;
        input.request = (uint64_t)i + 1;
        input.document_revision = 6;
        input.kind = i == 2 ? NC_INPUT_CURVE_POINT : NC_INPUT_TEXT;
        if (i == 2) {
            input.point[2] = 4.0;
        }
        input.text = (const uint8_t *)around[i];
        input.text_len = strlen(around[i]);
        r = reply();
        CHECK(nc_session_feed(created.session, &input, &r) == NC_OK && r.transition == NC_TRANSITION_PROMPT);
        memset(&rstate, 0, sizeof rstate);
        rstate.version = NC_ABI_VERSION;
        rstate.size = sizeof rstate;
        CHECK(nc_session_rectangle_state(created.session, &rstate) == NC_OK);
        CHECK(rstate.mode == NC_RECT_MODE_AROUND_CURVE && rstate.step_count == 3);
        CHECK(rstate.steps[0] == NC_RECT_STEP_CURVE_SELECT && rstate.steps[1] == NC_RECT_STEP_CURVE_CENTER);
        CHECK(rstate.steps[2] == NC_RECT_STEP_CURVE_CORNER && rstate.step_index == (uint32_t)(i == 0 ? 0 : i));
    }
    CHECK(rstate.step == NC_RECT_STEP_CURVE_CORNER && rstate.point_count == 1 && rstate.points[0][2] == 4.0);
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

    /* SelBadObjects (#999): selects visible, unlocked invalid objects only. */
    NcSelectionObject bad_objs[3] = {
        {(const uint8_t *)"Good", 4, NC_OBJECT_BREP, 0, 6, 0, NULL, 0, NULL, 0, NULL, 0},
        {(const uint8_t *)"Bad", 3, NC_OBJECT_BREP, NC_OBJECT_INVALID, 1, 0, NULL, 0, NULL, 0, NULL, 0},
        {(const uint8_t *)"HidBad", 6, NC_OBJECT_CURVE, NC_OBJECT_INVALID | NC_OBJECT_HIDDEN, 0, 0, NULL, 0, NULL, 0, NULL, 0}
    };
    uint32_t bad_rows[3];
    uint8_t bad_report[64];
    NcSelectionRequest bad_sel;
    memset(&bad_sel, 0, sizeof bad_sel);
    bad_sel.version = NC_ABI_VERSION;
    bad_sel.size = sizeof bad_sel;
    bad_sel.command = NC_SELECT_BAD_OBJECTS;
    bad_sel.objects = bad_objs;
    bad_sel.object_count = 3;
    bad_sel.rows = bad_rows;
    bad_sel.rows_capacity = 3;
    bad_sel.report = bad_report;
    bad_sel.report_capacity = sizeof bad_report;
    CHECK(nc_selection_compute(&bad_sel) == NC_OK && bad_sel.rows_len == 1 && bad_rows[0] == 1);
    CHECK(bad_sel.apply == NC_APPLY_DOCUMENT);
    uint32_t bad_wanted[1] = {bad_rows[0]};
    bad_sel.wanted = bad_wanted;
    bad_sel.wanted_count = 1;
    CHECK(nc_selection_report(&bad_sel) == NC_OK && bad_sel.has_report == 1);
    CHECK(bad_sel.report_len == strlen("1 surface added to selection."));
    CHECK(memcmp(bad_report, "1 surface added to selection.", bad_sel.report_len) == 0);

    /* Polygon (#321): nc_session_polygon_state reports live state and CreatePolygon points. */
    NcSessionConfig polygoning = {NC_ABI_VERSION, sizeof polygoning, NC_COMMAND_POLYGON, 0, 9, NULL};
    r = reply();
    created = nc_session_create(&polygoning, &r);
    CHECK(created.status == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    NcPolygonState pstate;
    memset(&pstate, 0, sizeof pstate);
    pstate.version = NC_ABI_VERSION;
    pstate.size = sizeof pstate;
    CHECK(nc_session_polygon_state(created.session, &pstate) == NC_OK);
    CHECK(pstate.step_index == 0 && pstate.pending_option == 0 && pstate.num_sides == 5);
    CHECK(pstate.flags == NC_POLYGON_FLAG_INSCRIBED && pstate.point_count == 0);
    const char *pinputs[2] = {"2,3", "5,7"};
    for (int i = 0; i < 2; ++i) {
        memset(&input, 0, sizeof input);
        input.version = NC_ABI_VERSION;
        input.size = sizeof input;
        input.request = (uint64_t)i + 1;
        input.document_revision = 9;
        input.kind = NC_INPUT_TEXT;
        input.text = (const uint8_t *)pinputs[i];
        input.text_len = strlen(pinputs[i]);
        r = reply();
        CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
    }
    CHECK(r.transition == NC_TRANSITION_EFFECT && r.effect_kind == NC_EFFECT_CREATE_POLYGON);
    CHECK(nc_session_destroy(created.session) == NC_OK);
    CHECK(nc_session_count() == 0);
    /* Line (#219): nc_session_line_state reports Vertical/Angled/BothSides state and axis. */
    NcSessionConfig lining_v = {NC_ABI_VERSION, sizeof lining_v, NC_COMMAND_LINE, 0, 9, NULL};
    r = reply();
    created = nc_session_create(&lining_v, &r);
    CHECK(created.status == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    const char *linputs[3] = {"BothSides=Yes", "Vertical", "1,2,0"};
    for (int i = 0; i < 3; ++i) {
        memset(&input, 0, sizeof input);
        input.version = NC_ABI_VERSION;
        input.size = sizeof input;
        input.request = (uint64_t)i + 1;
        input.document_revision = 9;
        input.kind = NC_INPUT_TEXT;
        input.text = (const uint8_t *)linputs[i];
        input.text_len = strlen(linputs[i]);
        r = reply();
        CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
    }
    NcLineState lstate;
    memset(&lstate, 0, sizeof lstate);
    lstate.version = NC_ABI_VERSION;
    lstate.size = sizeof lstate;
    CHECK(nc_session_line_state(created.session, &lstate) == NC_OK);
    CHECK(lstate.step_index == 1 && lstate.pending_option == 0 && lstate.mode == NC_LINE_MODE_VERTICAL);
    CHECK(lstate.flags == (NC_LINE_FLAG_BOTH_SIDES | NC_LINE_FLAG_HAS_AXIS));
    CHECK(lstate.arg_count == 1 && lstate.arg_kinds[0] == NC_LINE_ARG_POINT);
    CHECK(lstate.args[0][0] == 1.0 && lstate.args[0][1] == 2.0 && lstate.args[0][2] == 0.0);
    CHECK(lstate.axis_origin[0] == 1.0 && lstate.axis_origin[1] == 2.0 && lstate.axis_dir[2] == 1.0);
    CHECK(nc_session_destroy(created.session) == NC_OK);
    CHECK(nc_session_count() == 0);
    /* FilletEdge (#232): the typed state and one host edge operation. */
    NcSessionConfig filleting = {NC_ABI_VERSION, sizeof filleting, NC_COMMAND_FILLET_EDGE, 0, 9, NULL};
    char bevel_prompt[256];
    r = reply();
    r.prompt = (uint8_t *)bevel_prompt;
    r.prompt_capacity = sizeof bevel_prompt;
    created = nc_session_create(&filleting, &r);
    CHECK(created.status == NC_OK && r.transition == NC_TRANSITION_PROMPT);
    const NcText bevel_owner = {(const uint8_t *)"Box", 3};
    NcContext bevel_ctx;
    memset(&bevel_ctx, 0, sizeof bevel_ctx);
    bevel_ctx.version = NC_ABI_VERSION;
    bevel_ctx.size = sizeof bevel_ctx;
    bevel_ctx.xaxis[0] = bevel_ctx.yaxis[1] = bevel_ctx.zaxis[2] = 1.0;
    bevel_ctx.model_unit = (const uint8_t *)"Millimeters";
    bevel_ctx.model_unit_len = 11;
    bevel_ctx.selection = &bevel_owner;
    bevel_ctx.selection_len = 1;
    memset(&input, 0, sizeof input);
    input.version = NC_ABI_VERSION;
    input.size = sizeof input;
    input.request = 1;
    input.document_revision = 9;
    input.kind = NC_INPUT_POINT;
    input.point[0] = 4.0;
    input.point[1] = NC_BEVEL_OP_ADD;
    input.context = &bevel_ctx;
    r = reply();
    r.prompt = (uint8_t *)bevel_prompt;
    r.prompt_capacity = sizeof bevel_prompt;
    CHECK(nc_session_feed(created.session, &input, &r) == NC_OK);
    double bevel_rows[1][3];
    NcBevelState bstate;
    memset(&bstate, 0, sizeof bstate);
    bstate.version = NC_ABI_VERSION;
    bstate.size = sizeof bstate;
    bstate.edges = bevel_rows;
    bstate.edges_capacity = 1;
    CHECK(nc_session_bevel_state(created.session, &bstate) == NC_OK);
    CHECK(bstate.phase == NC_BEVEL_PHASE_SELECT_EDGES && bstate.pick == NC_BEVEL_PICK_EDGES);
    CHECK(bstate.flags == (NC_BEVEL_STATE_SHOW | NC_BEVEL_STATE_TRIM_AND_JOIN | NC_BEVEL_STATE_AUTO_CHAIN));
    CHECK(bstate.edge_count == 1 && bstate.next_size == 1.0 && bstate.direction == 2);
    CHECK(bevel_rows[0][0] == 4.0 && bevel_rows[0][1] == 1.0 && bevel_rows[0][2] == 1.0);
    CHECK(nc_session_destroy(created.session) == NC_OK);
    CHECK(nc_session_count() == 0);
    /* Mode families (#729/#730): HideSwap hides the visible row, shows the hidden one. */
    const uint8_t mp_modes[3] = {0, 1, 2};
    uint8_t mp_new[3] = {9, 9, 9};
    char mp_message[64];
    NcModePlanRequest mp;
    memset(&mp, 0, sizeof mp);
    mp.version = NC_ABI_VERSION;
    mp.size = sizeof mp;
    mp.operation = NC_MODE_PLAN_HIDE_SWAP;
    mp.phase = NC_MODE_PLAN_BEGIN;
    mp.modes = mp_modes;
    mp.count = 3;
    mp.new_modes = mp_new;
    mp.message = (uint8_t *)mp_message;
    mp.message_capacity = sizeof mp_message;
    CHECK(nc_mode_plan(&mp) == NC_OK && mp.outcome == NC_MODE_PLAN_READY && mp.changed == 2);
    CHECK(mp_new[0] == 1 && mp_new[1] == 0 && mp_new[2] == 2);
    CHECK(mp.message_len == 30 && memcmp(mp_message, "Hid 1 object, showed 1 object.", 30) == 0);
    /* PlanarSrf (#715): a closed curve goes to the builder; the non-curve is ignored by name. */
    const uint8_t ps_rows[2] = {NC_PLANARSRF_CURVE | NC_PLANARSRF_CLOSED, 0};
    const char ps_names[] = "S\0B";
    uint8_t ps_build[2] = {9, 9};
    char ps_message[64];
    NcPlanarSrfPlan ps;
    memset(&ps, 0, sizeof ps);
    ps.version = NC_ABI_VERSION;
    ps.size = sizeof ps;
    ps.phase = NC_PLANARSRF_PLAN;
    ps.rows = ps_rows;
    ps.count = 2;
    ps.build = ps_build;
    ps.message = (uint8_t *)ps_message;
    ps.message_capacity = sizeof ps_message;
    CHECK(nc_planarsrf_plan(&ps) == NC_OK && ps.outcome == NC_PLANARSRF_BUILD);
    CHECK(ps_build[0] == 1 && ps_build[1] == 0);
    ps.phase = NC_PLANARSRF_RESULT;
    ps.names = (const uint8_t *)ps_names;
    ps.names_len = sizeof ps_names; /* "S\0B\0" */
    ps.built = 1;
    CHECK(nc_planarsrf_plan(&ps) == NC_OK && ps.outcome == NC_PLANARSRF_DONE);
    CHECK(ps.message_len == 22 && memcmp(ps_message, "Not curves, ignored: B", 22) == 0);
    /* Dir: clicking the second object flips row 1; a short buffer writes nothing. */
    const uint8_t dir_kinds[2] = {NC_DIR_CURVE, NC_DIR_SURFACE};
    uint8_t dir_out[32];
    CHECK(nc_dir_plan(NC_DIR_INPUT, 0, dir_kinds, 2, (const uint8_t *)"L\0S\0s", 5, dir_out, 32) == 3);
    CHECK(memcmp(dir_out, "21", 3) == 0);
    CHECK(nc_dir_plan(NC_DIR_INPUT, 0, NULL, 0, NULL, 0, dir_out, 4) == -(ptrdiff_t)NC_CAPACITY);
    /* Layer commands: SetLayerToObject on an object of layer 1 makes it current. */
    static const char layer_in[] = "4\t0\t0\nL\tA\t-1\t1\nL\tB\t-1\t1\nO\t1\t0\t2";
    uint8_t layer_out[64];
    const ptrdiff_t layer_len = nc_layer_plan((const uint8_t *)layer_in, sizeof layer_in - 1, layer_out, 64);
    CHECK(layer_len == 43 && memcmp(layer_out, "ok\nK\t1\nR\tSetLayerToObject: B is now current", 43) == 0);
    CHECK(nc_layer_plan((const uint8_t *)layer_in, sizeof layer_in - 1, layer_out, 8) == -(ptrdiff_t)NC_CAPACITY);
    puts("command-core C ABI witness: ok");
    return 0;
}
