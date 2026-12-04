#ifndef NARWHAL_COMMAND_CORE_H
#define NARWHAL_COMMAND_CORE_H
/* Native command sessions, ABI 1 (#203 engine, #205 shared-protocol subset). Shipped
 * inside the application-core library; the production Point command uses it.
 *
 * Every record starts with {version, size}; size must equal sizeof(record) and
 * version NC_ABI_VERSION. Reserved fields must be zero. No call retains a caller
 * pointer, and no panic unwinds across this boundary (a poisoned registry fails
 * closed with NC_FAILED). Any status other than NC_OK leaves the session
 * unchanged; on NC_CAPACITY only prompt_len/message_len are written (required
 * byte counts) and the SAME request may be retried with larger buffers.
 * Text is UTF-8, not NUL-terminated, at most NC_MAX_TEXT bytes, no NUL bytes.
 * Calls are thread-safe; distinct sessions are fully independent. */
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

#define NC_ABI_VERSION 1u
#define NC_MAX_TEXT 4096u
#define NC_SESSION_LIMIT 64u

#define NC_OK 0
#define NC_MALFORMED 1        /* bad record, value, text or incoherent outcome */
#define NC_VERSION_MISMATCH 2
#define NC_CAPACITY 3         /* reply buffers too small; retry same request */
#define NC_STALE 4            /* unknown handle/effect or revision older than observed */
#define NC_BUSY 5             /* an effect is pending: only its outcome is accepted */
#define NC_FAILED 6           /* internal failure; registry fails closed */
#define NC_CLOSED 7           /* session finished; destroy it */
#define NC_DUPLICATE 8        /* request or effect outcome already accepted */
#define NC_OUT_OF_ORDER 9     /* request id below one already accepted */
#define NC_UNSUPPORTED 10     /* valid but unimplemented command/input; nothing changed */
#define NC_LIMIT 11           /* session table full or handle generations exhausted */

#define NC_COMMAND_POINT 1u
#define NC_COMMAND_DELETE 2u  /* #234: objects only; control points stay in the host */
#define NC_COMMAND_HIDE 3u    /* #234: selection set; silent */
#define NC_COMMAND_LOCK 4u    /* #234: selection set; silent */
#define NC_COMMAND_SHOW 5u    /* #234: no steps; every Hidden object */
#define NC_COMMAND_UNLOCK 6u  /* #234: no steps; every Locked object */
#define NC_COMMAND_MOVE 7u    /* #234: set, from, to; Vertical implemented */

#define NC_INPUT_ENTER 1u
#define NC_INPUT_CANCEL 2u
#define NC_INPUT_TEXT 3u      /* one typed line, parsed natively (coordinates, numbers, options) */
#define NC_INPUT_POINT 4u     /* host-resolved WORLD point (a viewport pick); finite */

#define NC_TRANSITION_PROMPT 1u
#define NC_TRANSITION_EFFECT 2u
#define NC_TRANSITION_DONE 3u
#define NC_TRANSITION_CANCELLED 4u
#define NC_TRANSITION_FAILED 5u

#define NC_EFFECT_CREATE_POINT 1u
#define NC_EFFECT_DELETE_OBJECTS 2u /* names via nc_session_effect_names */
#define NC_EFFECT_HIDE_OBJECTS 3u   /* Mode Hidden on every object with each name */
#define NC_EFFECT_LOCK_OBJECTS 4u   /* Mode Locked on every object with each name */
#define NC_EFFECT_SHOW_HIDDEN 5u    /* Mode Normal on every Hidden object; no names */
#define NC_EFFECT_UNLOCK_LOCKED 6u  /* Mode Normal on every Locked object; no names */
#define NC_EFFECT_TRANSLATE_OBJECTS 7u /* first object per name, by the vector in point[] */

#define NC_REPLY_CLEAR_SELECTION 1u /* host must clear the viewport selection */

/* APPLIED: CREATE_POINT revision > effect_revision, text = display name.
 * HIDE/LOCK/SHOW/UNLOCK/TRANSLATE text = changed count in canonical decimal
 * (HIDE/LOCK/TRANSLATE: no more than the name count); revision >= effect_revision (an attribute edit is journalled
 * and published by the next observed capture).
 * DELETE_OBJECTS text = removed count in canonical decimal (<= the effect's name
 * count); revision > effect_revision exactly when that count is nonzero, else equal. */
#define NC_OUTCOME_APPLIED 1u
#define NC_OUTCOME_FAILED 2u    /* revision == effect_revision; text = reason */
#define NC_OUTCOME_CANCELLED 3u /* revision == effect_revision; no text */

typedef struct { uint32_t slot, generation; } NcSession;

typedef struct { const uint8_t *text; size_t len; } NcText;

/* Host facts for one call, copied before the call returns. NULL means World Top
 * CPlane, "Millimeters", nothing selected. Plane values must be finite; the unit
 * is non-empty; selection entries are non-empty object names (<= 65536). */
typedef struct {
    uint32_t version, size;
    double origin[3], xaxis[3], yaxis[3], zaxis[3];
    const uint8_t *model_unit;
    size_t model_unit_len;
    const NcText *selection;
    size_t selection_len;
} NcContext;

typedef struct {
    uint32_t version, size;
    uint32_t command, reserved;
    uint64_t document_revision;
    const NcContext *context; /* read by begin (preselection) */
} NcSessionConfig;

typedef struct { int32_t status; NcSession session; } NcSessionResult;

/* request: nonzero and strictly increasing per session. document_revision: the
 * host's current revision, never below one the session already observed. */
typedef struct {
    uint32_t version, size;
    uint64_t request, document_revision;
    uint32_t kind, reserved;
    double point[3];          /* zero unless kind is NC_INPUT_POINT */
    const uint8_t *text;
    size_t text_len;
    const NcContext *context;
} NcInput;

/* Reports the outcome of the pending effect named by {request, effect}. */
typedef struct {
    uint32_t version, size;
    uint64_t request, effect, document_revision;
    uint32_t outcome, reserved;
    const uint8_t *text;
    size_t text_len;
} NcEffectResult;

/* A native executor's exclusive claim on the pending effect (#234). In: request,
 * effect, document_revision (the host's CURRENT revision, which must equal the
 * effect's base). Out on NC_OK only: effect_kind, effect_revision, point, copied
 * from the session. */
typedef struct {
    uint32_t version, size;
    uint64_t request, effect, document_revision;
    uint32_t effect_kind, reserved;
    uint64_t effect_revision;
    double point[3];
} NcClaim;

/* The object names of a pending effect (#234). In: request, effect. Out: count and
 * names_len (required bytes) on NC_OK and NC_CAPACITY; on NC_OK the names, separated
 * by single NUL bytes, no trailing NUL. Names are the selection the session took. */
typedef struct {
    uint32_t version, size;
    uint64_t request, effect;
    uint32_t count, reserved;
    uint8_t *names;
    size_t names_capacity, names_len;
} NcEffectNames;

/* Caller-owned. Buffers may be NULL only with zero capacity. On NC_OK all output
 * fields are written: effect/effect_kind/effect_revision/point are zero unless
 * transition is NC_TRANSITION_EFFECT. */
typedef struct {
    uint32_t version, size;
    uint64_t request, document_revision;
    uint32_t transition, effect_kind;
    uint32_t flags, reserved;   /* NC_REPLY_*; reserved written as zero */
    uint64_t effect, effect_revision;
    double point[3];
    uint8_t *prompt;
    size_t prompt_capacity, prompt_len;
    uint8_t *message;
    size_t message_capacity, message_len;
} NcReply;

uint32_t nc_abi_version(void);
/* Creates a session and writes its first prompt (reply request 0). On any
 * failure no session exists. */
NcSessionResult nc_session_create(const NcSessionConfig *config, NcReply *out);
/* An NC_TRANSITION_EFFECT reply obliges the host to perform exactly that effect
 * against effect_revision and report it with nc_session_resolve BEFORE feeding
 * more input (feeds, including Cancel, return NC_BUSY meanwhile). The host must
 * not publish anything for a session it destroys with an effect pending. */
int32_t nc_session_feed(NcSession session, const NcInput *input, NcReply *out);
int32_t nc_session_resolve(NcSession session, const NcEffectResult *result, NcReply *out);
/* Claim the pending effect BEFORE touching the document, so a repeated or stale
 * delivery is refused before publication. NC_DUPLICATE if already claimed or
 * resolved; NC_STALE for an unknown effect/session or a revision other than the
 * effect's base. Refusals change nothing. The claimant must still resolve it. */
int32_t nc_session_claim(NcSession session, NcClaim *claim);
/* Read-only: never changes the session. Zero names for an effect that carries none.
 * NC_STALE/NC_DUPLICATE/NC_CLOSED as nc_session_resolve would refuse that effect. */
int32_t nc_session_effect_names(NcSession session, NcEffectNames *names);
/* Valid in every state; the handle is stale afterwards and is never reissued.
 * Handles are lifetime checks, not capabilities: in-process callers can guess them. */
int32_t nc_session_destroy(NcSession session);
/* Live sessions, finished-but-undestroyed included. Diagnostic only. */
uint32_t nc_session_count(void);

#ifdef __cplusplus
}
#endif
#endif
