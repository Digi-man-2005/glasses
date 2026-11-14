#include "button_gpio.h"
#include "driver/gpio.h"

void button_gpio_init(void) {
    gpio_config_t c = {
        .pin_bit_mask = 1ULL << GL_BUTTON_GPIO,
        .mode = GPIO_MODE_INPUT,
        .pull_up_en = GL_BUTTON_ACTIVE_LOW ? GPIO_PULLUP_ENABLE : GPIO_PULLUP_DISABLE,
        .pull_down_en = GL_BUTTON_ACTIVE_LOW ? GPIO_PULLDOWN_DISABLE : GPIO_PULLDOWN_ENABLE,
        .intr_type = GPIO_INTR_DISABLE,
    };
    gpio_config(&c);
}

bool button_gpio_pressed(void) { return gpio_get_level(GL_BUTTON_GPIO) == (GL_BUTTON_ACTIVE_LOW ? 0 : 1); }
