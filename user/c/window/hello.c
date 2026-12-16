#include <sumi/application.h>
#include <sumi/window.h>

static void ready(SumiApplication *app, void *context) {
    (void)context;
    sumi_window_show(sumi_window_create(app, "Hello", 400, 200));
}

int main(void) {
    SumiApplicationDelegate delegate = {
        .size = sizeof(SumiApplicationDelegate),
        .version = SUMI_DELEGATE_V1,
        .did_finish_launching = ready,
    };
    return sumi_application_run(&delegate, NULL);
}
