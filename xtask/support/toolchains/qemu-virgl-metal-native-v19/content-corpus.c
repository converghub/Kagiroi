#include "ui/cocoa-window-content.h"
#include "ui/cocoa-guest-viewport.h"
#include <assert.h>
#include <stdlib.h>

static void word(uint8_t *p, uint32_t v) { for (int i=0;i<4;++i) p[i]=v>>(i*8); }
static CocoaContentSnapshot ready(void)
{
    CocoaContentSnapshot s={0}; uint8_t raw[48]={0}, sha[32]={1};
    word(raw,0x104);word(raw+4,1);word(raw+8,11);word(raw+32,800);
    word(raw+36,500);word(raw+40,1);
    CocoaPresentTexture t={.generation=1,.registry_id=42,.format=80,
        .width=800,.height=500,.crop_width=800,.crop_height=500,.y0_top=true};
    assert(cocoa_present_flush(&s.frames,raw,48,sha,2,&t)==1);
    CocoaPresentWindow w={.drawable_id=0,.drawable_format=80,.drawable_registry_id=42,
        .drawable_width=800,.drawable_height=500,.window_number=7,.screen_number=7,
        .visible=true,.occlusion_visible=true,.screen_present=true};
    CocoaPresentTicket ticket=cocoa_present_select(&s.frames,1,1,&w);
    cocoa_present_completed(&s.frames,ticket,4,false);
    assert(cocoa_content_ready(&s,1));return s;
}
static CocoaContentBinding binding(void)
{
    CocoaContentBinding b={.ordinal=1,.native_draw_count=2,.texture_generation=1,
        .request_sha256={1},.native_prefix_sha256={2},.owner_pid=1,.window_number=7,.screen_number=7,
        .window_frame={100,200,832,564},.shareable_frame={100,100,832,564},
        .content_rect={16,16,800,500},.scale=1,.visible=true,
        .occlusion_visible=true,.screen_present=true,.on_screen=true};
    return b;
}
int main(int argc,char **argv)
{
    assert(argc==2);int c=atoi(argv[1]);CocoaContentSnapshot s=ready();CocoaContentBinding b=binding();
    s.records[0].state=COCOA_CONTENT_PENDING;
    switch(c) {
    case 0:
        assert(cocoa_content_begin(&s,1,&b));assert(cocoa_content_finish_binding(&s,1,&b));
        assert(!s.frames.records[0].presented && s.frames.records[0].drawable_id==0);
        assert(s.records[0].has_before && s.records[0].has_after);break;
    case 1:
        b.owner_pid=0;assert(!cocoa_content_begin(&s,1,&b));
        assert(s.records[0].failure==COCOA_CONTENT_GEOMETRY);break;
    case 2:
        assert(cocoa_content_begin(&s,1,&b));b.native_draw_count=4;
        assert(!cocoa_content_finish_binding(&s,1,&b));
        assert(s.records[0].failure==COCOA_CONTENT_CHANGED);break;
    case 3:
        assert(cocoa_content_begin(&s,1,&b));b.native_prefix_sha256[0]^=1;
        assert(!cocoa_content_finish_binding(&s,1,&b));break;
    case 4:
        assert(cocoa_content_begin(&s,1,&b));b.window_frame.x+=1;
        assert(!cocoa_content_finish_binding(&s,1,&b));break;
    case 5:
        b.visible=false;assert(!cocoa_content_begin(&s,1,&b));break;
    case 6:
        b.texture_generation=2;assert(!cocoa_content_begin(&s,1,&b));break;
    case 7:
        b.content_rect.x=40;assert(!cocoa_content_begin(&s,1,&b));break;
    case 8:
        assert(!cocoa_content_finish_binding(&s,0,&b));assert(s.frames.loss);break;
    case 9:
        assert(cocoa_content_begin(&s,1,&b));assert(!cocoa_content_begin(&s,1,&b));assert(s.frames.loss);break;
    case 10:
        cocoa_content_fail(&s,1,COCOA_CONTENT_CAPTURE);cocoa_content_fail(&s,1,COCOA_CONTENT_OUTPUT);
        assert(s.records[0].failure==COCOA_CONTENT_CAPTURE);break;
    case 11: {
        double x,y;
        /* Same view-local result for GPU point bounds and CPU pixel bounds. */
        assert(cocoa_guest_coordinates(400,250,800,500,800,500,&x,&y));assert(x==400 && y==250);
        assert(cocoa_guest_coordinates(200,125,400,250,800,500,&x,&y));assert(x==400 && y==250);
        assert(!cocoa_guest_coordinates(1,1,0,500,800,500,&x,&y));
        assert(cocoa_guest_coordinates(0,500,800,500,800,500,&x,&y));assert(x==0 && y==0);
        break;
    }
    case 12: {
        /* Fixed host padding is removed before fitting the guest aspect. */
        double x,y;
        assert(cocoa_guest_fit(1032-32,1032-32,800,500,&x,&y));assert(x==1000 && y==625);
        assert(cocoa_guest_fit(432-32,282-32,800,500,&x,&y));assert(x==400 && y==250);
        assert(!cocoa_guest_fit(0,100,800,500,&x,&y));break;
    }
    default:abort();
    }
    return 0;
}
