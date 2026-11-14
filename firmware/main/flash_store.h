#pragma once
#include "gl_store.h"

/* Flash-backed settings/calibration store on the `gl_store` partition (4 sectors, see partitions.csv).
 * NVS is only used by NimBLE for bonds. */
int flash_store_init(gl_store_t *out);
