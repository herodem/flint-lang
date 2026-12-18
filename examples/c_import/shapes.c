#include "shapes.h"
#include <stdio.h>
#include <stdlib.h>

struct canvas { int32_t count, capacity; shape *items; char text[64]; };

canvas *canvas_new(int32_t capacity) {
    canvas *c = malloc(sizeof *c);
    c->count = 0;
    c->capacity = capacity;
    c->items = malloc(sizeof(shape) * (size_t)capacity);
    return c;
}
bool canvas_add(canvas *c, const shape *s) {
    if (c->count == c->capacity) return false;
    c->items[c->count++] = *s;
    return true;
}
double canvas_area(const canvas *c) {
    double a = 0;
    for (int i = 0; i < c->count; i++) {
        const shape *s = &c->items[i];
        a += s->kind == SHAPE_CIRCLE ? 3.141592653589793 * s->w * s->w : s->w * s->h;
    }
    return a;
}
const char *canvas_describe(const canvas *c) {
    snprintf((char *)c->text, sizeof c->text, "canvas with %d shapes", c->count);
    return c->text;
}
void canvas_free(canvas *c) { free(c->items); free(c); }
shape shapes_unit(void) { shape s = { SHAPE_RECT, 1, 1, 0 }; return s; }
