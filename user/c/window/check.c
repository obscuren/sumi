/* Run on Sumi against both the static and the shared runtime. */
#include <stdio.h>
#include <string.h>
#include <sumi/window.h>

static SumiWindow *window;
static int failed, loss;
#ifdef SUMI_CHECK_ORDER
static const unsigned order[] = {1, 2, 3, 4, 7, 8, 9, 10, 11, 12};
static size_t observed;
#define ORDER_COUNT (sizeof order / sizeof order[0])
#endif
static void ready(SumiApplication *app, void *ctx) {
    (void)ctx;
    window = sumi_window_create(app, "Hello", 400, 200);
    /* V1 must reject a second window without disturbing the first. */
    if (window && sumi_window_create(app, "Extra", 400, 200)) failed = 1;
    if (!window || sumi_window_show(window)) failed = 1;
}
static void event(SumiApplication *app, const SumiEvent *e, void *ctx) {
    SumiFrame f, expired;
    SumiEvent other;
    unsigned i;
    (void)ctx;
    if (sumi_application_next(app, &other, 0) >= 0) failed = 1;
    if (loss && e->kind == SUMI_DID_OPEN) {
        FILE *m = fopen("mapped", "w");
        if (!m) failed = 1;
        else { fputs("ok", m); fclose(m); }
    }
    switch (e->kind) {
    case SUMI_WILL_FINISH: case SUMI_DID_FINISH: case SUMI_READY:
    case SUMI_DID_OPEN: case SUMI_SHOULD_CLOSE: case SUMI_WILL_CLOSE:
    case SUMI_DID_CLOSE: case SUMI_LAST_WINDOW_CLOSED:
    case SUMI_SHOULD_TERMINATE: case SUMI_WILL_TERMINATE:
#ifdef SUMI_CHECK_ORDER
        if (observed >= ORDER_COUNT || order[observed] != e->kind) failed = 1;
        else ++observed;
#endif
        printf("%u\n", e->kind);
        fflush(stdout);
        break;
    case SUMI_DRAW:
        if (sumi_window_frame(window, &f)) { failed = 1; break; }
        expired = f;
        if (sumi_frame_release(window, &f) || f.pixels ||
            !sumi_frame_release(window, &expired) || sumi_window_frame(window, &f)) {
            failed = 1;
            break;
        }
        if (!sumi_frame_commit(window, &expired) || f.width != e->width ||
            f.height != e->height) failed = 1;
        for (i = 0; i < f.width * f.height; ++i) f.pixels[i] = 0x375364;
        if (sumi_frame_commit(window, &f) || f.pixels || !sumi_frame_commit(window, &f))
            failed = 1;
        break;
    case SUMI_DESKTOP_LOST:
        puts("lost");
        fflush(stdout);
        break;
    }
}
static int loop(void) {
    SumiApplication *app = sumi_application_create();
    SumiEvent e;
    uint64_t deferred = 0;
    int s, vote;
    if (!app) return 1;
    for (;;) {
        s = sumi_application_next(app, &e, 0);
        if (!s) s = sumi_application_next(app, &e, 1);
        if (s != SUMI_EVENT) break;
        event(app, &e, NULL);
        if (e.kind == SUMI_DID_FINISH) ready(app, NULL);
        vote = e.kind == SUMI_SHOULD_CLOSE ? SUMI_DEFER : SUMI_ALLOW;
        if (sumi_application_finish(app, &e, vote)) return 2;
        if (vote == SUMI_DEFER) {
            deferred = e.id;
            if (sumi_application_complete(app, deferred, SUMI_ALLOW) ||
                !sumi_application_complete(app, deferred, SUMI_ALLOW)) return 3;
        }
    }
    return sumi_application_release(app) || s != SUMI_DONE || !deferred;
}
static int run(int argc, char **argv) {
    SumiApplicationDelegate d = {0};
    union {
        SumiApplicationDelegate alignment;
        unsigned char bytes[offsetof(SumiApplicationDelegate, should_close) + 1];
    } storage;
    unsigned char *short_table = storage.bytes;
    loss = argc > 1 && !strcmp(argv[1], "lost");
    d.version = 2;
    d.size = sizeof d;
    if (!sumi_application_run(&d, NULL)) return 4;
    d.version = SUMI_DELEGATE_V1;
    d.size = 4;
    if (!sumi_application_run(&d, NULL)) return 5;
    if (argc > 1 && !strcmp(argv[1], "loop")) return loop() || failed;
    d.size = sizeof storage.bytes;
    d.did_finish_launching = ready;
    d.event = event;
    memcpy(short_table, &d, sizeof storage.bytes);
    short_table[sizeof storage.bytes - 1] = 0xff;
    return sumi_application_run((const SumiApplicationDelegate *)short_table, NULL) || failed;
}

int main(int argc, char **argv) {
    int result = run(argc, argv);
#ifdef SUMI_CHECK_ORDER
    if (!loss && observed != ORDER_COUNT) return 6;
#endif
    return result;
}
