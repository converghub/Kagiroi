/* Exercise actual CREATE_2D args through the shared production helper. */
#define VIRGL_RENDERER_UNSTABLE_APIS
#include <virglrenderer.h>
#include <assert.h>
#include <stdlib.h>

struct virgl_renderer_resource_create_args production_2d_args(
    uint32_t resource, uint32_t format, uint32_t width, uint32_t height);
struct virgl_renderer_resource_create_args before_2d_args(
    uint32_t resource, uint32_t format, uint32_t width, uint32_t height);

static void preserved(struct virgl_renderer_resource_create_args args,
                      uint32_t resource, uint32_t format,
                      uint32_t width, uint32_t height)
{
    assert(args.handle == resource && args.target == 2 && args.format == format);
    assert(args.width == width && args.height == height);
    assert(args.depth == 1 && args.array_size == 1);
    assert(args.last_level == 0 && args.nr_samples == 0 && args.flags == 1);
}

static int native_scanout_capable(struct virgl_renderer_resource_create_args args)
{
    return args.bind == (VIRGL_RES_BIND_RENDER_TARGET | VIRGL_RES_BIND_SCANOUT);
}

int main(int argc, char **argv)
{
    assert(argc == 2);
    int test = atoi(argv[1]);
    assert(test >= 0 && test < 4);
    if (test == 2) {
        struct virgl_renderer_resource_create_args old =
            before_2d_args(1, 1, 1280, 720);
        preserved(old, 1, 1, 1280, 720);
        assert(old.bind == VIRGL_RES_BIND_RENDER_TARGET);
        assert(!native_scanout_capable(old));
    } else {
        uint32_t resource = test == 0 ? 1 : 29;
        uint32_t format = test == 0 ? 1 : 67;
        uint32_t width = test == 3 ? UINT32_MAX : test == 0 ? 1280 : 1731;
        uint32_t height = test == 3 ? 1 : test == 0 ? 720 : 961;
        struct virgl_renderer_resource_create_args args =
            production_2d_args(resource, format, width, height);
        preserved(args, resource, format, width, height);
        assert(native_scanout_capable(args));
    }
    return 0;
}
