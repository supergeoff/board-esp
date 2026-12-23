set(sources bilan.c display.c)
if(CONFIG_BILAN_RADIOS)
    list(APPEND sources radios.c)
endif()

idf_component_register(
    SRCS ${sources}
    INCLUDE_DIRS "."
    PRIV_REQUIRES esp_timer esp_driver_gpio esp_lcd heap bt esp_wifi
)

# display.c counts a frame in lv_display_flush_ready, which the Waveshare adapter calls when its
# last transfer ends. It also catches a failed transfer in esp_lcd_panel_draw_bitmap.
target_link_libraries(${COMPONENT_LIB} INTERFACE "-Wl,--wrap=lv_display_flush_ready" "-Wl,--wrap=esp_lcd_panel_draw_bitmap")

# With LV_ATTRIBUTE_FAST_MEM_USE_IRAM, LVGL puts the same function in two IRAM sections, which
# GCC reports as an error. The Waveshare example relaxes the same warning.
if(CONFIG_BILAN_CONFIG_PARTIAL)
    idf_component_get_property(lvgl_lib lvgl__lvgl COMPONENT_LIB)
    target_compile_options(${lvgl_lib} PRIVATE -Wno-error=attributes)
endif()
