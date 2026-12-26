// AAPCS64 leaf: low eight bits of w0, w1, w2 are background, foreground and alpha.
// The upper bits are unspecified at a narrow integer boundary. Use no memory.
.text
.p2align 2
.global dawn_blend_channel_exact
.type dawn_blend_channel_exact,%function
dawn_blend_channel_exact:
    and w0, w0, #255
    and w1, w1, #255
    and w2, w2, #255
    mov w3, #255
    sub w3, w3, w2
    mul w0, w0, w3
    madd w0, w1, w2, w0
    add w0, w0, #128
    add w0, w0, w0, lsr #8
    lsr w0, w0, #8
    ret
.size dawn_blend_channel_exact, .-dawn_blend_channel_exact
.global dawn_blend_channel_exact_end
dawn_blend_channel_exact_end:
