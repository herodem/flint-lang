#include <stdbool.h>
#include <stdint.h>
typedef struct { int32_t x; int32_t y; uint8_t tag; double w; } Pt;
double area(const Pt *p) { return p->x * p->y * p->w; }
void grow(Pt *p, int32_t by) { p->x += by; p->y += by; p->tag = 7; }
bool is_big(int32_t v) { return v > 100; }
int8_t neg(int8_t v) { return -v; }
uint8_t inc(uint8_t v) { return v + 1; }
float half(float f) { return f / 2; }
const char *greet(void) { return "hi from C"; }
