#ifndef APP_H
#define APP_H
#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"
#include "gl_dev.h"

/* Placeholder IDs until allocated. TODO(vid-pid): replace before shipping; the host
 * daemon discovers the control device by this pair. */
#define GL_USB_VID 0x303A
#define GL_USB_PID 0x4001

extern gl_dev_t g_dev;
extern SemaphoreHandle_t g_dev_lock; /* every gl_dev_* call must hold this */

static inline void gl_lock(void) { xSemaphoreTake(g_dev_lock, portMAX_DELAY); }
static inline void gl_unlock(void) { xSemaphoreGive(g_dev_lock); }
uint32_t app_now_ms(void);
#endif
