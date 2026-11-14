# Stand-in ring firmware (v0) for a spare ESP32-S3 or ESP32-C3: our ring GATT service AND a standard HID
# consumer-control profile. The gesture and protocol code is the portable C in common/ring_core, so the real
# ring (nRF52/nRF54) only needs its own BLE shim. Build: idf.py set-target esp32c3 (or esp32s3) && idf.py build
cmake_minimum_required(VERSION 3.16)
set(EXTRA_COMPONENT_DIRS ${CMAKE_CURRENT_LIST_DIR}/components)
include($ENV{IDF_PATH}/tools/cmake/project.cmake)
project(ring_fw)
