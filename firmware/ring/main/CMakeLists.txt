idf_component_register(
    SRCS ring_main.c ring_ble.c
    INCLUDE_DIRS "."
    REQUIRES ring_core nvs_flash esp_timer driver bt esp_system)
