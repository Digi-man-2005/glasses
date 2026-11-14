idf_component_register(
    SRCS main.c usb_link.c ble_ring.c ble_central.c button_gpio.c flash_store.c imu_bno086.c temp_sensor.c
    INCLUDE_DIRS "."
    REQUIRES glasses_core sh2 nvs_flash esp_timer driver bt esp_system esp_partition)
