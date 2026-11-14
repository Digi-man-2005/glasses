# Vendored: CEVA SH-2 reference driver library

* Upstream: https://github.com/ceva-dsp/sh2
* Pinned release: **v1.4.0**, commit `b514b1e2586ddc195e553dac89fc94c637b25298`
* Files: copied verbatim, unmodified (`euler.*`, `sh2.*`, `sh2_err.h`, `sh2_hal.h`, `sh2_SensorValue.*`, `sh2_util.*`, `shtp.*`, upstream `README.md`)
* License: Apache License 2.0 (each source file carries the header "Licensed under the Apache License,
  Version 2.0 ... and any applicable agreements you may have with CEVA, Inc."). `LICENSE` here is the standard
  Apache-2.0 text (upstream ships no separate LICENSE file; it is the unmodified text from the ESP-IDF tree);
  `NOTICE.txt` is upstream's notice and must be kept with any redistribution.
* Used for: the BNO086 driver (`firmware/main/imu_bno086.c`), game rotation vector over SPI.
* Updating: replace the files from a newer tag, update the tag and commit above, rebuild, re-run the bring-up IMU checks.

CEVA and the CEVA logo are trademarks of CEVA, Inc.
