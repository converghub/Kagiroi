#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <QuartzCore/CAMetalLayer.h>
#include "cocoa-window-present-blocks.h"
#include <assert.h>

@interface FixtureCommand : NSObject {
    MTLCommandBufferHandler handler;
}
- (void)addCompletedHandler:(MTLCommandBufferHandler)value;
- (void)fire;
- (MTLCommandBufferStatus)status;
- (NSError *)error;
@end
@implementation FixtureCommand
- (void)addCompletedHandler:(MTLCommandBufferHandler)value { handler = [value copy]; }
- (void)fire { handler((id<MTLCommandBuffer>)self); }
- (MTLCommandBufferStatus)status { return MTLCommandBufferStatusCompleted; }
- (NSError *)error { return nil; }
- (void)dealloc { [handler release]; [super dealloc]; }
@end

@interface FixtureDrawable : NSObject {
    MTLDrawablePresentedHandler handler;
}
- (void)addPresentedHandler:(MTLDrawablePresentedHandler)value;
- (void)fire;
- (NSUInteger)drawableID;
- (CFTimeInterval)presentedTime;
@end
@implementation FixtureDrawable
- (void)addPresentedHandler:(MTLDrawablePresentedHandler)value { handler = [value copy]; }
- (void)fire { handler((id<MTLDrawable>)self); }
- (NSUInteger)drawableID { return 0; }
- (CFTimeInterval)presentedTime { return 42.25; }
- (void)dealloc { [handler release]; [super dealloc]; }
@end

static CocoaPresentTicket expected;
static unsigned completions, presentations, read_done;
static void completed(CocoaPresentTicket t, uint32_t status, bool error)
{
    assert(t.ordinal == expected.ordinal && t.ticket_id == expected.ticket_id &&
           t.texture_generation == expected.texture_generation && t.drawable_id == expected.drawable_id);
    assert(status == 4 && !error); ++completions;
}
static void presented(CocoaPresentTicket t, uint64_t drawable_id, double time)
{
    assert(t.ordinal == expected.ordinal && t.ticket_id == expected.ticket_id &&
           t.texture_generation == expected.texture_generation && t.drawable_id == expected.drawable_id);
    assert(drawable_id == 0 && time == 42.25); ++presentations;
}
int main(void)
{
    @autoreleasepool {
        for (int order = 0; order < 2; ++order) {
            FixtureCommand *command = [FixtureCommand new];
            FixtureDrawable *drawable = [FixtureDrawable new];
            int *read = malloc(sizeof(*read)); *read = 17;
            CocoaPresentTicket ticket = {1, 1, 9, 0}; expected = ticket;
            cocoa_present_install_handlers((id<MTLCommandBuffer>)command,
                (id<CAMetalDrawable>)drawable, ticket, completed, presented,
                ^{ assert(*read == 17); free(read); ++read_done; });
            /* Mutating the source value cannot alter either copied handler. */
            ticket = (CocoaPresentTicket){0};
            if (order == 0) { [command fire]; [drawable fire]; }
            else { [drawable fire]; [command fire]; }
            assert(!ticket.ordinal && completions == (unsigned)order + 1 &&
                   presentations == (unsigned)order + 1 && read_done == (unsigned)order + 1);
            [command release]; [drawable release];
        }
    }
    return 0;
}
