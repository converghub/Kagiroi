/* Actual GPU corpus for the same cached integer-read pass used by Cocoa. */
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <dispatch/dispatch.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "cocoa-metal-scanout.h"

static void require(bool valid, const char *reason)
{
    if (!valid) { fprintf(stderr, "metal_scanout_corpus:%s\n", reason); exit(1); }
}
static void pixel(uint8_t *p, uint32_t x, uint32_t y)
{
    p[0] = (x * 17 + y * 31) & 255;
    p[1] = (x * 7 + y * 43) & 255;
    p[2] = (x * 59 + y * 11) & 255;
    p[3] = 255;
}
static id<MTLTexture> texture(id<MTLDevice> d, NSUInteger w, NSUInteger h,
                             MTLPixelFormat format, MTLTextureUsage usage)
{
    MTLTextureDescriptor *desc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:
        format width:w height:h mipmapped:NO];
    desc.storageMode = MTLStorageModeShared;
    desc.usage = usage;
    id<MTLTexture> t = [d newTextureWithDescriptor:desc];
    require(t != nil, "texture_creation");
    return t;
}
static void complete(id<MTLCommandBuffer> cb)
{
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    [cb addCompletedHandler:^(id<MTLCommandBuffer> actual) {
        (void)actual;
        dispatch_semaphore_signal(done);
    }];
    [cb commit];
    require(dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC)) == 0,
            "command_deadline");
    require(cb.status == MTLCommandBufferStatusCompleted && cb.error == nil,
            "command_not_completed");
    dispatch_release(done);
}
static uint64_t draw_case(id<MTLDevice> device, id<MTLCommandQueue> queue,
    id<MTLRenderPipelineState> pipeline, uint32_t sw, uint32_t sh,
    uint32_t x, uint32_t y, uint32_t w, uint32_t h, bool flip, bool old_blit)
{
    id<MTLTexture> src = texture(device, sw, sh, MTLPixelFormatBGRA8Unorm,
                                 MTLTextureUsageShaderRead);
    id<MTLTexture> dst = texture(device, w, h, MTLPixelFormatBGRA8Unorm,
                                 MTLTextureUsageRenderTarget);
    uint8_t *input = malloc((size_t)sw * sh * 4);
    uint8_t *actual = malloc((size_t)w * h * 4);
    require(input && actual, "fixture_allocation");
    for (uint32_t row = 0; row < sh; row++)
        for (uint32_t col = 0; col < sw; col++) pixel(input + 4 * (row * sw + col), col, row);
    [src replaceRegion:MTLRegionMake2D(0, 0, sw, sh) mipmapLevel:0
              withBytes:input bytesPerRow:sw * 4];
    memset(actual, 0x5a, (size_t)w * h * 4);
    [dst replaceRegion:MTLRegionMake2D(0, 0, w, h) mipmapLevel:0
              withBytes:actual bytesPerRow:w * 4];
    id<MTLCommandBuffer> cb = [queue commandBuffer];
    require(cb != nil, "command_creation");
    if (old_blit) {
        id<MTLBlitCommandEncoder> blit = [cb blitCommandEncoder];
        require(blit != nil, "old_blit_creation");
        [blit copyFromTexture:src sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(x,y,0)
                  sourceSize:MTLSizeMake(w,h,1) toTexture:dst destinationSlice:0
             destinationLevel:0 destinationOrigin:MTLOriginMake(0,0,0)];
        [blit endEncoding];
    } else {
        require(cocoa_metal_scanout_encode(cb, pipeline, src, dst, x, y, flip), "shared_encode");
    }
    complete(cb);
    [dst getBytes:actual bytesPerRow:w * 4 fromRegion:MTLRegionMake2D(0,0,w,h) mipmapLevel:0];
    uint64_t mismatch = 0;
    CocoaMetalScanoutParams params = {x,y,sh,flip};
    for (uint32_t row=0;row<h;row++) for (uint32_t col=0;col<w;col++) {
        uint32_t sx, sy;
        require(cocoa_metal_scanout_coordinate(params,col,row,&sx,&sy), "shared_coordinate");
        /* Independent equation also checks the pure helper; full backing H. */
        require(sx == x+col && sy == (flip ? sh-1-(y+row) : y+row), "coordinate_equation");
        uint8_t expected[4]; pixel(expected,sx,sy);
        if (memcmp(actual+4*(row*w+col),expected,4)) mismatch++;
    }
    free(input); free(actual); [src release]; [dst release];
    return mismatch;
}
int main(void)
{
    @autoreleasepool {
        const uint64_t registry = 4294968567ULL;
        id<MTLDevice> d = MTLCreateSystemDefaultDevice();
        require(d && d.registryID == registry, "actual_device_binding");
        id<MTLCommandQueue> queue = [d newCommandQueue];
        require(queue != nil, "queue_creation");
        NSError *error = nil;
        id<MTLRenderPipelineState> pipeline = cocoa_metal_scanout_pipeline(d, MTLPixelFormatBGRA8Unorm, &error);
        if (error) fprintf(stderr, "%s\n", error.localizedDescription.UTF8String);
        require(pipeline != nil, "pipeline_creation");
        NSMutableArray *cases = [NSMutableArray array];
        for (unsigned flip=0;flip<2;flip++) {
            uint64_t mismatch = draw_case(d,queue,pipeline,1280,720,0,0,1280,720,flip,false);
            require(mismatch == 0,"full_output_coverage_or_bytes");
            [cases addObject:@{@"case":@"full-1280x720",@"y0_top":@(flip),@"pixels":@921600,@"mismatched_pixels":@(mismatch)}];
            mismatch = draw_case(d,queue,pipeline,9,7,3,2,4,3,flip,false);
            require(mismatch == 0,"nonzero_crop_or_full_backing_origin");
            [cases addObject:@{@"case":@"nonzero-crop-9x7-3-2-4x3",@"y0_top":@(flip),@"pixels":@12,@"mismatched_pixels":@(mismatch)}];
        }
        uint64_t old_mismatch = draw_case(d,queue,pipeline,9,7,3,2,4,3,true,true);
        require(old_mismatch > 0,"old_blit_negative_control_must_reject");
        [cases addObject:@{@"case":@"old-straight-blit-negative",@"mismatched_pixels":@(old_mismatch),@"rejected":@YES}];
        require(cocoa_metal_scanout_bounds(9,7,3,2,4,3), "bounds_valid");
        require(!cocoa_metal_scanout_bounds(9,7,8,6,2,2) &&
                !cocoa_metal_scanout_bounds(9,7,UINT64_MAX,0,1,1) &&
                !cocoa_metal_scanout_bounds(UINT64_MAX,7,0,0,1,1) &&
                !cocoa_metal_scanout_bounds(9,7,0,0,0,1), "bounds_invalid");
        [cases addObject:@{@"case":@"overflow-empty-source-bounds",@"rejected":@YES}];
        uint32_t sx,sy;
        require(!cocoa_metal_scanout_coordinate((CocoaMetalScanoutParams){0,0,7,2},0,0,&sx,&sy) &&
                !cocoa_metal_scanout_coordinate((CocoaMetalScanoutParams){UINT32_MAX,0,7,0},1,0,&sx,&sy) &&
                !cocoa_metal_scanout_coordinate((CocoaMetalScanoutParams){0,6,7,1},0,1,&sx,&sy),
                "coordinate_invalid");
        [cases addObject:@{@"case":@"coordinate-overflow-flag-row",@"rejected":@YES}];
        id<MTLTexture> src=texture(d,9,7,MTLPixelFormatBGRA8Unorm,MTLTextureUsageShaderRead);
        id<MTLTexture> dst=texture(d,4,3,MTLPixelFormatBGRA8Unorm,MTLTextureUsageRenderTarget);
        id<MTLTexture> wrong=texture(d,4,3,MTLPixelFormatRGBA8Unorm,MTLTextureUsageRenderTarget);
        id<MTLCommandBuffer> cb=[queue commandBuffer];
        require(!cocoa_metal_scanout_encode(nil,pipeline,src,dst,0,0,false),"nil_command");
        require(!cocoa_metal_scanout_encode(cb,nil,src,dst,0,0,false),"nil_pipeline");
        require(!cocoa_metal_scanout_encode(cb,pipeline,nil,dst,0,0,false),"nil_source");
        require(!cocoa_metal_scanout_encode(cb,pipeline,src,wrong,0,0,false),"wrong_format");
        require(!cocoa_metal_scanout_encode(cb,pipeline,src,dst,8,0,false),"invalid_crop");
        [cases addObject:@{@"case":@"shared-encoder-nil-command",@"rejected":@YES}];
        [cases addObject:@{@"case":@"shared-encoder-nil-pipeline",@"rejected":@YES}];
        [cases addObject:@{@"case":@"shared-encoder-nil-source",@"rejected":@YES}];
        [cases addObject:@{@"case":@"shared-encoder-format",@"rejected":@YES}];
        [cases addObject:@{@"case":@"shared-encoder-crop",@"rejected":@YES}];
        [src release];[dst release];[wrong release];
        NSDictionary *record=@{@"schema":@"kagiroi.cocoa_metal_scanout_gpu_corpus.v1",
            @"device_name":d.name,@"device_registry_id":@(d.registryID),@"pixel_format":@(MTLPixelFormatBGRA8Unorm),
            @"cases_passed":@(cases.count),@"cases":cases,@"cached_pipeline_creations":@1,
            @"actual_display_gpu_work":@YES,@"guest_started":@NO,@"acceptance_eligible":@NO,
            @"release_proof":@NO,@"direct_merge":@NO};
        NSData *data=[NSJSONSerialization dataWithJSONObject:record options:NSJSONWritingPrettyPrinted error:&error];
        require(data != nil,"result_encode");
        fwrite(data.bytes,1,data.length,stdout);fputc('\n',stdout);
        [pipeline release];[queue release];[d release];
    }
    return 0;
}
