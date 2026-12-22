idf_component_register(
    SRCS "veille.c"
    REQUIRES esp_driver_gpio esp_driver_i2c esp_driver_spi esp_hw_support esp_timer
)
