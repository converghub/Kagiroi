// SPDX-License-Identifier: MIT
// Rasterize only the pinned MIT font installed with winrun.
#include "quickjs.h"
#define STB_TRUETYPE_IMPLEMENTATION
#define STBTT_STATIC
#include "stb_truetype.h"
#include <limits.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
  char path[PATH_MAX];
  const char *family;
  stbtt_fontinfo info;
  int loaded;
} face;
static face faces[2] = {{.family = "DOSGothic"}, {.family = "DOSPilgi"}};
static int load_face(face *fnt) {
  if (fnt->loaded)
    return fnt->loaded > 0;
  fnt->loaded = -1;
  FILE *f = fopen(fnt->path, "rb");
  if (!f)
    return 0;
  if (fseek(f, 0, SEEK_END)) {
    fclose(f);
    return 0;
  }
  long size = ftell(f);
  if (size < 12 || size > 16 * 1024 * 1024 || fseek(f, 0, SEEK_SET)) {
    fclose(f);
    return 0;
  }
  unsigned char *data = malloc((size_t)size);
  int ok = data && fread(data, 1, size, f) == (size_t)size &&
           stbtt_InitFont(&fnt->info, data, 0);
  fclose(f);
  if (!ok) {
    free(data);
    return 0;
  }
  fnt->loaded = 1;
  return 1;
}

static void set_number(JSContext *ctx, JSValue obj, const char *key,
                       int value) {
  JS_SetPropertyStr(ctx, obj, key, JS_NewInt32(ctx, value));
}

static JSValue list_fonts(JSContext *ctx, JSValueConst self, int argc,
                          JSValueConst *argv) {
  JSValue array = JS_NewArray(ctx);
  unsigned count = 0;
  for (int i = 0; i < 2; i++) {
    face *fnt = &faces[i];
    if (!load_face(fnt))
      continue;
    int ascent, descent, gap, advance, bearing, xmin, ymin, xmax, ymax;
    stbtt_GetFontVMetrics(&fnt->info, &ascent, &descent, &gap);
    stbtt_GetCodepointHMetrics(&fnt->info, 'x', &advance, &bearing);
    stbtt_GetFontBoundingBox(&fnt->info, &xmin, &ymin, &xmax, &ymax);
    float scale = stbtt_ScaleForPixelHeight(&fnt->info, 16);
    JSValue obj = JS_NewObject(ctx);
    JS_SetPropertyStr(ctx, obj, "face", JS_NewString(ctx, fnt->family));
    set_number(ctx, obj, "ascent", (int)ceilf(ascent * scale));
    set_number(ctx, obj, "descent", (int)ceilf(-descent * scale));
    set_number(ctx, obj, "average", (int)roundf(advance * scale));
    set_number(ctx, obj, "maximum", (int)ceilf((xmax - xmin) * scale));
    set_number(ctx, obj, "weight", 400);
    set_number(ctx, obj, "fixed", 0);
    JS_SetPropertyUint32(ctx, array, count++, obj);
  }
  return array;
}

// Rasterize one Unicode scalar into a GDI glyph mask, with the horizontal
// advance and bearing.
static JSValue glyph(JSContext *ctx, JSValueConst self, int argc,
                     JSValueConst *argv) {
  int32_t scalar, height, weight;
  if (argc != 4 || JS_ToInt32(ctx, &scalar, argv[0]) ||
      JS_ToInt32(ctx, &height, argv[1]) || JS_ToInt32(ctx, &weight, argv[2]) ||
      height < 1 || height > 256 || scalar < 0 || scalar > 0x10ffff)
    return JS_ThrowRangeError(ctx, "invalid glyph request");
  const char *family = JS_ToCString(ctx, argv[3]);
  if (!family)
    return JS_EXCEPTION;
  int preferred =
      !strcmp(family, "DOSPilgi") || (scalar >= 0x2e80 && scalar < 0x10000);
  JS_FreeCString(ctx, family);
  face *fnt = &faces[preferred], *fallback = &faces[1 - preferred];
  if (!load_face(fnt) || !stbtt_FindGlyphIndex(&fnt->info, scalar) ||
      stbtt_IsGlyphEmpty(&fnt->info,
                         stbtt_FindGlyphIndex(&fnt->info, scalar))) {
    if (load_face(fallback) && stbtt_FindGlyphIndex(&fallback->info, scalar))
      fnt = fallback;
  }
  if (!load_face(fnt))
    return JS_ThrowInternalError(ctx, "packaged typefaces unavailable");
  int advance, bearing, ascent, descent, gap, w, h, x, y;
  float scale = stbtt_ScaleForPixelHeight(&fnt->info, (float)height);
  stbtt_GetFontVMetrics(&fnt->info, &ascent, &descent, &gap);
  stbtt_GetCodepointHMetrics(&fnt->info, scalar, &advance, &bearing);
  unsigned char *mask = stbtt_GetCodepointBitmap(&fnt->info, scale, scale,
                                                 scalar, &w, &h, &x, &y);
  JSValue obj = JS_NewObject(ctx);
  set_number(ctx, obj, "width", w);
  set_number(ctx, obj, "height", h);
  set_number(ctx, obj, "x", x);
  set_number(ctx, obj, "y", y + (int)ceilf(ascent * scale));
  set_number(ctx, obj, "advance", (int)roundf(advance * scale));
  JS_SetPropertyStr(ctx, obj, "mask",
                    JS_NewArrayBufferCopy(ctx, mask, (size_t)w * h));
  stbtt_FreeBitmap(mask, NULL);
  return obj;
}

void register_fonts(JSContext *ctx, JSValue global, const char *root) {
  for (int i = 0; i < 2; i++)
    snprintf(faces[i].path, sizeof(faces[i].path), "%s/fonts/%s.ttf", root,
             faces[i].family);
  JS_SetPropertyStr(ctx, global, "systemFonts",
                    JS_NewCFunction(ctx, list_fonts, "systemFonts", 0));
  JS_SetPropertyStr(ctx, global, "systemGlyph",
                    JS_NewCFunction(ctx, glyph, "systemGlyph", 4));
}
