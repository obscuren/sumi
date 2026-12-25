#ifndef SUMI_APPLICATION_H
#define SUMI_APPLICATION_H
#include <stddef.h>
#include <stdint.h>
#include <string.h>

/* One owner on the creating thread. Release an application once, after
 * finishing its events. Callbacks borrow both the app and event, may
 * request quit, and must not release the app or re-enter dispatch. */
typedef struct SumiApplication SumiApplication;
typedef struct SumiWindow SumiWindow;
typedef struct {
    uintptr_t object;
    uint64_t id;
    uint32_t *pixels;
    uint32_t kind, width, height, scale, code, mods;
    int32_t x, y, value;
} SumiEvent;
/* Draw at the first SUMI_DRAW. SUMI_BECAME_KEY never comes before a picture
 * of the window has been on the screen. */
enum {
    SUMI_WILL_FINISH = 1, SUMI_DID_FINISH, SUMI_READY, SUMI_DID_OPEN,
    SUMI_RESIZE, SUMI_DRAW, SUMI_SHOULD_CLOSE, SUMI_WILL_CLOSE,
    SUMI_DID_CLOSE, SUMI_LAST_WINDOW_CLOSED, SUMI_SHOULD_TERMINATE,
    SUMI_WILL_TERMINATE, SUMI_DESKTOP_LOST, SUMI_BECAME_KEY,
    SUMI_RESIGNED_KEY, SUMI_BECAME_ACTIVE, SUMI_RESIGNED_ACTIVE,
    SUMI_FULLSCREEN, SUMI_VISIBILITY, SUMI_KEY = 21, SUMI_MOTION, SUMI_BUTTON
};
enum { SUMI_ALLOW, SUMI_CANCEL, SUMI_DEFER };
enum { SUMI_IDLE, SUMI_EVENT, SUMI_DONE };
enum { SUMI_DELEGATE_V1 = 1 };
#ifdef __cplusplus
extern "C" {
#endif
int sumi_window_v1(uint32_t, void *, SumiEvent *, const char *);
#ifdef __cplusplus
}
#endif

static inline SumiApplication *sumi_application_create(void) {
    SumiEvent r = {0};
    if (sumi_window_v1(1, NULL, &r, NULL)) return NULL;
    return (SumiApplication *)r.object;
}
static inline int sumi_application_release(SumiApplication *app) {
    SumiEvent r = {0};
    return sumi_window_v1(2, app, &r, NULL);
}
/* Returns SUMI_EVENT, SUMI_IDLE (poll only), SUMI_DONE or a negative
 * error. Finish every delivered event once before the next read. */
static inline int sumi_application_next(SumiApplication *app, SumiEvent *e, int wait) {
    if (!e) return -1;
    memset(e, 0, sizeof *e);
    return sumi_window_v1(wait ? 5 : 6, app, e, NULL);
}
static inline int sumi_application_finish(SumiApplication *app, const SumiEvent *e, int vote) {
    SumiEvent r = {0};
    r.id = e->id;
    r.value = vote;
    return sumi_window_v1(7, app, &r, NULL);
}
static inline int sumi_application_quit(SumiApplication *app) {
    SumiEvent r = {0};
    return sumi_window_v1(11, app, &r, NULL);
}
/* Complete a deferred close or quit once. The ID is scoped to this app. */
static inline int sumi_application_complete(SumiApplication *app, uint64_t id, int vote) {
    SumiEvent r = {0};
    r.id = id;
    r.value = vote;
    return sumi_window_v1(12, app, &r, NULL);
}

typedef struct {
    uint32_t size, version;
    void (*will_finish_launching)(SumiApplication *, void *);
    void (*did_finish_launching)(SumiApplication *, void *);
    void (*event)(SumiApplication *, const SumiEvent *, void *);
    int (*should_close)(SumiApplication *, uint64_t, void *);
    int (*should_terminate)(SumiApplication *, uint64_t, void *);
    void (*will_terminate)(SumiApplication *, void *);
} SumiApplicationDelegate;

/* Copy complete fields only. An older or shorter allocation need not be
 * aligned like the full struct. Never form a reference to a missing field. */
static inline int sumi_application_run(const SumiApplicationDelegate *table, void *ctx) {
    SumiApplicationDelegate d = {0};
    SumiApplication *app;
    SumiEvent e;
    uint32_t size;
    int status, vote, result = 0;
    if (!table) return -1;
    memcpy(&size, table, sizeof size);
    if (size < 8) return -1;
#define SUMI_READ_FIELD(f) do { \
    size_t off = offsetof(SumiApplicationDelegate, f); \
    if (size >= off + sizeof d.f) \
        memcpy(&d.f, (const unsigned char *)table + off, sizeof d.f); \
} while (0)
    SUMI_READ_FIELD(version);
    if (d.version != SUMI_DELEGATE_V1) return -1;
    SUMI_READ_FIELD(will_finish_launching);
    SUMI_READ_FIELD(did_finish_launching);
    SUMI_READ_FIELD(event);
    SUMI_READ_FIELD(should_close);
    SUMI_READ_FIELD(should_terminate);
    SUMI_READ_FIELD(will_terminate);
#undef SUMI_READ_FIELD
    app = sumi_application_create();
    if (!app) return -1;
    while ((status = sumi_application_next(app, &e, 1)) == SUMI_EVENT) {
        vote = SUMI_ALLOW;
        if (d.event) d.event(app, &e, ctx);
        switch (e.kind) {
        case SUMI_WILL_FINISH:
            if (d.will_finish_launching) d.will_finish_launching(app, ctx);
            break;
        case SUMI_DID_FINISH:
            if (d.did_finish_launching) d.did_finish_launching(app, ctx);
            break;
        case SUMI_SHOULD_CLOSE:
            if (d.should_close) vote = d.should_close(app, e.id, ctx);
            break;
        case SUMI_SHOULD_TERMINATE:
            if (d.should_terminate) vote = d.should_terminate(app, e.id, ctx);
            break;
        case SUMI_WILL_TERMINATE:
            if (d.will_terminate) d.will_terminate(app, ctx);
            break;
        case SUMI_DESKTOP_LOST:
            result = -1;
            break;
        }
        status = sumi_application_finish(app, &e, vote);
        if (status) break;
    }
    if (sumi_application_release(app)) return -1;
    return status == SUMI_DONE ? result : -1;
}
#endif
