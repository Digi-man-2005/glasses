#include "gl_button.h"
#include "gl_dev.h"
#include <string.h>

enum { S_IDLE, S_DOWN, S_LONG_HELD, S_WAIT2, S_DOWN2 };

void gl_button_init(gl_button_t *b) { memset(b, 0, sizeof *b); }

int gl_button_update(gl_button_t *b, uint32_t now, bool pressed) {
    /* debounce */
    if (pressed != b->raw) { b->raw = pressed; b->raw_t = now; }
    if (b->raw != b->level && (now - b->raw_t) >= GL_BTN_DEBOUNCE_MS) b->level = b->raw;
    bool down = b->level;

    switch (b->state) {
    case S_IDLE:
        if (down) { b->state = S_DOWN; b->t = now; }
        break;
    case S_DOWN:
        if (!down) { b->state = S_WAIT2; b->t = now; }
        else if (now - b->t >= GL_BTN_LONG_MS) { b->state = S_LONG_HELD; return GL_BTN_LONG; }
        break;
    case S_LONG_HELD:
        if (!down) b->state = S_IDLE;
        break;
    case S_WAIT2:
        if (down) { b->state = S_DOWN2; b->t = now; }
        else if (now - b->t >= GL_BTN_DOUBLE_MS) { b->state = S_IDLE; return GL_BTN_CLICK; }
        break;
    case S_DOWN2:
        if (!down) { b->state = S_IDLE; return GL_BTN_DOUBLE; }
        if (now - b->t >= GL_BTN_LONG_MS) { b->state = S_LONG_HELD; return GL_BTN_LONG; }
        break;
    }
    return -1;
}
