#define cocoa_startup_window_front_once prior_startup_window_front_once
#include PRIOR_STARTUP_HEADER
#undef cocoa_startup_window_front_once
#undef COCOA_STARTUP_WINDOW_H
#include "cocoa-startup-window.h"
#include <assert.h>
#include <stdlib.h>

int main(int argc, char **argv)
{
    assert(argc == 2);
    int which = atoi(argv[1]);
    bool pending = true;
    switch (which) {
    case 0: /* Normal startup display has no application-active precondition. */
        assert(cocoa_startup_window_front_once(&pending, true));
        assert(!pending);
        break;
    case 1: /* A later app switch cannot reorder a consumed startup window. */
        assert(cocoa_startup_window_front_once(&pending, true));
        assert(!cocoa_startup_window_front_once(&pending, true));
        assert(!cocoa_startup_window_front_once(&pending, false));
        break;
    case 2: /* The missing-window failure does not consume the one-shot. */
        assert(!cocoa_startup_window_front_once(&pending, false));
        assert(pending);
        assert(cocoa_startup_window_front_once(&pending, true));
        assert(!pending);
        break;
    case 3: /* No pending request or no owned window cannot order a window. */
        assert(!cocoa_startup_window_front_once(NULL, true));
        assert(!cocoa_startup_window_front_once(&pending, false));
        assert(pending);
        pending = false;
        assert(!cocoa_startup_window_front_once(&pending, true));
        break;
    case 4: /* The helper before 0017 refuses an inactive display; the current one displays. */
        assert(!prior_startup_window_front_once(&pending, false, true));
        assert(pending);
        assert(cocoa_startup_window_front_once(&pending, true));
        assert(!pending);
        break;
    default:
        return 2;
    }
    return 0;
}
