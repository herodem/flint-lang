/* A small C library used by main.fl through `use c "shapes.h";`. */
#include <stdbool.h>
#include <stdint.h>

#define SHAPES_MAX 16
#define SHAPES_FLAG_BIG (1 << 2)
#define SHAPES_NAME "shapes 1.0"
#define SHAPES_SCALE 2.5

typedef enum { SHAPE_CIRCLE, SHAPE_RECT = 10 } shape_kind;

typedef struct {
    shape_kind kind;
    double w;
    double h;
    uint8_t flags;
} shape;

typedef struct canvas canvas; /* opaque: only pointers */

canvas *canvas_new(int32_t capacity);
bool canvas_add(canvas *c, const shape *s);
double canvas_area(const canvas *c);
const char *canvas_describe(const canvas *c);
void canvas_free(canvas *c);
shape shapes_unit(void); /* a struct by value: not imported */
