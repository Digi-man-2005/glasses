#ifndef BUTTON_GPIO_H
#define BUTTON_GPIO_H
#include <stdbool.h>
#include "board_config.h" /* the button pin lives with every other pin */
void button_gpio_init(void);
bool button_gpio_pressed(void);
#endif
