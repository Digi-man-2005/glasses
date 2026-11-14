idf_component_register(
    SRCS main.c usb_link.c ble_ring.c button_gpio.c flash_store.c
    INCLUDE_DIRS "."
    REQUIRES glasses_core nvs_flash esp_timer driver bt esp_system esp_partition)
