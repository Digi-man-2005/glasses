#ifndef BUTTON_GPIO_H
#define BUTTON_GPIO_H
#include <stdbool.h>
/* The single user button. TODO(hw): GPIO number and polarity come from the board schematic. */
#define GL_BUTTON_GPIO 0
#define GL_BUTTON_ACTIVE_LOW 1
void button_gpio_init(void);
bool button_gpio_pressed(void);
#endif
