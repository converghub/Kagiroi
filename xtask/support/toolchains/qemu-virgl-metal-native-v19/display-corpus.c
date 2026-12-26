#include <assert.h>
#include <stdint.h>
#include <stdlib.h>
#include <epoxy/egl.h>
#include "cocoa-native-display-selection.h"

static unsigned platform_calls, default_calls;
static EGLDisplay expected;
static EGLDisplay EPOXY_CALLSPEC default_display(EGLNativeDisplayType display)
{
    (void)display;
    ++default_calls;
    return (EGLDisplay)(uintptr_t)99;
}
EGLDisplay (EPOXY_CALLSPEC *epoxy_eglGetDisplay)(EGLNativeDisplayType) = default_display;

static EGLDisplay EPOXY_CALLSPEC platform_display(EGLenum platform, void *native,
                                               const EGLint *attributes)
{
    ++platform_calls;
    assert(platform == EGL_PLATFORM_ANGLE_ANGLE && native == (void *)EGL_DEFAULT_DISPLAY);
    assert(attributes[0] == EGL_PLATFORM_ANGLE_TYPE_ANGLE);
    assert(attributes[1] == EGL_PLATFORM_ANGLE_TYPE_METAL_ANGLE);
    assert(attributes[2] == EGL_NONE);
    return expected;
}
int main(int argc, char **argv)
{
    assert(argc == 2);
    unsigned test = (unsigned)strtoul(argv[1], NULL, 10);
    assert(test < 2);
    expected = test == 0 ? (EGLDisplay)(uintptr_t)1 : EGL_NO_DISPLAY;
    EGLDisplay display = cocoa_native_metal_display(platform_display);
    assert(platform_calls == 1 && default_calls == 0);
    assert(display == expected);
    return 0;
}
