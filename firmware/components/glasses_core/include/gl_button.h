/* Button gesture classifier: click / double-click / long-press (spec §6).
 * Thresholds: double window 300 ms, long press 600 ms. Pure; feed raw level + time. */
#ifndef GL_BUTTON_H
#define GL_BUTTON_H
#include <stdbool.h>
#include <stdint.h>

#define GL_BTN_DOUBLE_MS 300
#define GL_BTN_LONG_MS 600
#define GL_BTN_DEBOUNCE_MS 20

typedef struct {
    uint8_t state;
    uint32_t t;       /* time of the last accepted edge */
    bool level;       /* debounced level */
    uint32_t raw_t;   /* time raw level last changed */
    bool raw;
} gl_button_t;

void gl_button_init(gl_button_t *b);
/* Call at >= 100 Hz. Returns GL_BTN_CLICK/GL_BTN_DOUBLE/GL_BTN_LONG (see gl_dev.h) or -1. */
int gl_button_update(gl_button_t *b, uint32_t now_ms, bool pressed);
#endif
