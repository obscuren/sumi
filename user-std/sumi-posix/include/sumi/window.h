#ifndef SUMI_WINDOW_H
#define SUMI_WINDOW_H
#include <sumi/application.h>

/* V1 has one ordinary window per direct process. Create it from did-finish.
 * The application owns the window and invalidates it on close or loss. */
static inline SumiWindow *sumi_window_create(SumiApplication *app, const char *title,
        uint32_t width, uint32_t height) {
    SumiEvent r = {0};
    if (!title) return NULL;
    while (r.code < 256 && title[r.code]) ++r.code;
    r.width = width;
    r.height = height;
    if (sumi_window_v1(3, app, &r, title)) return NULL;
    return (SumiWindow *)app;
}
static inline int sumi_window_show(SumiWindow *window) {
    SumiEvent r = {0};
    return sumi_window_v1(4, window, &r, NULL);
}
/* During SUMI_DRAW take one tightly packed XRGB8888 frame in physical
 * pixels. The pointer expires at commit or release. No event dispatch
 * can occur while a frame is borrowed. Repaint the entire frame. */
typedef SumiEvent SumiFrame;
static inline int sumi_window_frame(SumiWindow *window, SumiFrame *frame) {
    if (!frame) return -1;
    memset(frame, 0, sizeof *frame);
    return sumi_window_v1(8, window, frame, NULL);
}
static inline int sumi_frame_commit(SumiWindow *window, SumiFrame *frame) {
    int result = sumi_window_v1(9, window, frame, NULL);
    if (!result) frame->pixels = NULL;
    return result;
}
static inline int sumi_frame_release(SumiWindow *window, SumiFrame *frame) {
    int result = sumi_window_v1(10, window, frame, NULL);
    if (!result) frame->pixels = NULL;
    return result;
}
#endif
