#pragma once
#include "gl_drivers.h"
/* Install the stand-in (on-die) temperature source into `out`; leaves the stub if the sensor cannot start. */
void temp_sensor_init(gl_temp_driver_t *out);
