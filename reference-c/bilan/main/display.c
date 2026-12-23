// Panel and LVGL display, in two configurations.
//
// full:    one LVGL draw unit, one core, direct mode, one full-screen RGB565_SWAPPED buffer in
//          PSRAM. The whole screen goes out on the last flush, which waits for the end of the
//          DMA transfer.
// partial: the board package's own display setup (bsp_display_start): partial mode, two draw
//          units, two 50-line buffers, only the dirty areas go out.
//
// In both, a frame is counted when its last flush is ready, that is when the transfer is over.

#include <stdio.h>

#include "bsp/esp-bsp.h"
#include "display.h"
#include "esp_attr.h"
#include "esp_heap_caps.h"
#include "esp_lcd_panel_io.h"
#include "esp_lcd_panel_ops.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"
#include "freertos/task.h"

// Period of the LVGL refresh timer. The LVGL default is 33 ms, the Waveshare example uses 15 ms,
// and either would cap the frame rate.
#define REFRESH_PERIOD_MS 1

static portMUX_TYPE s_mux = portMUX_INITIALIZER_UNLOCKED;
static struct {
    uint32_t frames;
    uint64_t render_us;
    uint64_t transfer_us;
} s_count;

// Written by the LVGL task, read when the last flush is ready.
static volatile int64_t s_refresh_start_us;
static volatile int64_t s_flush_start_us;
static volatile int64_t s_render_us;

// The refresh and the start of the last flush bound the render time of a frame.
static void on_display_event(lv_event_t *event)
{
    if (lv_event_get_code(event) == LV_EVENT_REFR_START) {
        s_refresh_start_us = esp_timer_get_time();
    } else if (lv_display_flush_is_last(lv_event_get_target(event))) {
        s_flush_start_us = esp_timer_get_time();
        s_render_us = s_flush_start_us - s_refresh_start_us;
    }
}

// The linker redirects every call to lv_display_flush_ready here (see main/CMakeLists.txt). The
// Waveshare adapter makes that call from the SPI interrupt when a transfer is over.
void __real_lv_display_flush_ready(lv_display_t *disp);

void IRAM_ATTR __wrap_lv_display_flush_ready(lv_display_t *disp)
{
    if (lv_display_flush_is_last(disp)) {
        int64_t transfer_us = 0;
#if CONFIG_BILAN_CONFIG_FULL
        transfer_us = esp_timer_get_time() - s_flush_start_us;
#endif
        portENTER_CRITICAL_SAFE(&s_mux);
        s_count.frames++;
        s_count.render_us += s_render_us;
        s_count.transfer_us += transfer_us;
        portEXIT_CRITICAL_SAFE(&s_mux);
    }
    __real_lv_display_flush_ready(disp);
}

// Every call to esp_lcd_panel_draw_bitmap goes through here, in both configurations. The Waveshare
// adapter only logs a failed transfer and then marks the flush ready, which would count a frame
// that was never sent. A failure ends the run, as in the Rust program.
esp_err_t __real_esp_lcd_panel_draw_bitmap(esp_lcd_panel_handle_t panel, int x_start, int y_start, int x_end, int y_end, const void *color_data);

esp_err_t __wrap_esp_lcd_panel_draw_bitmap(esp_lcd_panel_handle_t panel, int x_start, int y_start, int x_end, int y_end, const void *color_data)
{
    esp_err_t err = __real_esp_lcd_panel_draw_bitmap(panel, x_start, y_start, x_end, y_end, color_data);
    if (err != ESP_OK) {
        printf("BILAN error transfer %s\n", esp_err_to_name(err));
        vTaskSuspend(NULL);
    }
    return err;
}

void display_take(uint32_t *frames, uint64_t *render_us, uint64_t *transfer_us)
{
    portENTER_CRITICAL(&s_mux);
    *frames = s_count.frames;
    *render_us = s_count.render_us;
    *transfer_us = s_count.transfer_us;
    s_count.frames = 0;
    s_count.render_us = 0;
    s_count.transfer_us = 0;
    portEXIT_CRITICAL(&s_mux);
}

static void tune_display(lv_display_t *disp)
{
    lv_timer_set_period(lv_display_get_refr_timer(disp), REFRESH_PERIOD_MS);
    lv_display_add_event_cb(disp, on_display_event, LV_EVENT_REFR_START, NULL);
    lv_display_add_event_cb(disp, on_display_event, LV_EVENT_FLUSH_START, NULL);
}

#if CONFIG_BILAN_CONFIG_FULL

// Limit given to the SPI bus, which rounds it up to two DMA descriptors: the pieces are 8184
// bytes. The PSRAM buffer is not given to the DMA
// directly (the board package leaves psram_dma_direct off): the driver copies each piece into an
// internal DMA buffer first, as the Rust driver does with its two 4 KiB buffers. The queue depth
// is 2, see sdkconfig.full.
#define TRANSFER_CHUNK_BYTES 4096

static esp_lcd_panel_handle_t s_panel;
static SemaphoreHandle_t s_transfer_done;
static SemaphoreHandle_t s_lock;

static bool IRAM_ATTR on_transfer_done(esp_lcd_panel_io_handle_t io, esp_lcd_panel_io_event_data_t *data, void *ctx)
{
    BaseType_t woken = pdFALSE;
    xSemaphoreGiveFromISR(s_transfer_done, &woken);
    return woken == pdTRUE;
}

// Direct mode calls this for every dirty area, with the same full-screen buffer. Only the last
// call sends, and it sends the whole screen and waits for the end of the transfer.
static void flush_whole_screen(lv_display_t *disp, const lv_area_t *area, uint8_t *pixels)
{
    if (lv_display_flush_is_last(disp)) {
        esp_lcd_panel_draw_bitmap(s_panel, 0, 0, PANEL_SIDE, PANEL_SIDE, pixels);
        xSemaphoreTake(s_transfer_done, portMAX_DELAY);
    }
    lv_display_flush_ready(disp);
}

static void lvgl_task(void *arg)
{
    for (;;) {
        xSemaphoreTakeRecursive(s_lock, portMAX_DELAY);
        lv_timer_handler();
        xSemaphoreGiveRecursive(s_lock);
        vTaskDelay(1);
    }
}

static uint32_t tick_ms(void)
{
    return (uint32_t)(esp_timer_get_time() / 1000);
}

lv_display_t *display_start(void)
{
    const bsp_display_config_t config = {.max_transfer_sz = TRANSFER_CHUNK_BYTES};
    esp_lcd_panel_io_handle_t io = NULL;
    if (bsp_display_new(&config, &s_panel, &io) != ESP_OK) {
        return NULL;
    }
    s_transfer_done = xSemaphoreCreateBinary();
    s_lock = xSemaphoreCreateRecursiveMutex();
    const esp_lcd_panel_io_callbacks_t callbacks = {.on_color_trans_done = on_transfer_done};
    if (!s_transfer_done || !s_lock ||
        esp_lcd_panel_io_register_event_callbacks(io, &callbacks, NULL) != ESP_OK) {
        return NULL;
    }

    const size_t bytes = PANEL_SIDE * PANEL_SIDE * sizeof(uint16_t);
    void *buffer = heap_caps_aligned_alloc(64, bytes, MALLOC_CAP_SPIRAM | MALLOC_CAP_8BIT);
    if (!buffer) {
        return NULL;
    }
    lv_init();
    lv_tick_set_cb(tick_ms);
    lv_display_t *disp = lv_display_create(PANEL_SIDE, PANEL_SIDE);
    lv_display_set_color_format(disp, LV_COLOR_FORMAT_RGB565_SWAPPED);
    lv_display_set_buffers(disp, buffer, NULL, bytes, LV_DISPLAY_RENDER_MODE_DIRECT);
    lv_display_set_flush_cb(disp, flush_whole_screen);
    tune_display(disp);
    if (xTaskCreate(lvgl_task, "lvgl", 8192, NULL, 6, NULL) != pdPASS) {
        return NULL;
    }
    return disp;
}

void display_lock(void)
{
    xSemaphoreTakeRecursive(s_lock, portMAX_DELAY);
}

void display_unlock(void)
{
    xSemaphoreGiveRecursive(s_lock);
}

#else

lv_display_t *display_start(void)
{
    lv_display_t *disp = bsp_display_start();
    if (!disp) {
        return NULL;
    }
    bsp_display_lock(-1);
    tune_display(disp);
    bsp_display_unlock();
    return disp;
}

void display_lock(void)
{
    bsp_display_lock(-1);
}

void display_unlock(void)
{
    bsp_display_unlock();
}

#endif
