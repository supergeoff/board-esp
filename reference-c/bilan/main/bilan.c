// Measurement program for the C/Rust comparison of phase 18. It draws the same two scenes as
// src/bin/bilan.rs, measures the same things and prints the same BILAN lines. It never touches
// the flash, so it keeps the saved network.

#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

#include "display.h"
#include "driver/gpio.h"
#include "esp_heap_caps.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#if CONFIG_BILAN_RADIOS
#include "radios.h"
#endif

#if CONFIG_BILAN_CONFIG_FULL
#define CONFIG_NAME "full"
#else
#define CONFIG_NAME "partial"
#endif

#define SETTLE_US 1000000LL
#define WINDOW_US 5000000LL
#define WINDOWS 3
#define PHASE_PERIOD_MS 2000
#define AMPLIFIER_PIN GPIO_NUM_46

enum scene { SCENE_DISK, SCENE_GRID };
static const char *const SCENE_NAMES[] = {"disk", "grid"};

static lv_obj_t *s_disk;
static lv_obj_t *s_group;

static lv_obj_t *new_rectangle(lv_obj_t *parent, int32_t size, int32_t radius, uint32_t color)
{
    lv_obj_t *rect = lv_obj_create(parent);
    lv_obj_remove_style_all(rect);
    lv_obj_set_size(rect, size, size);
    lv_obj_set_style_radius(rect, radius, 0);
    lv_obj_set_style_bg_color(rect, lv_color_hex(color), 0);
    lv_obj_set_style_bg_opa(rect, LV_OPA_COVER, 0);
    return rect;
}

// The background is #102038. The disk is 64 px, #ffe04b. The grid is 4 x 4 rectangles of 100 px
// with a 16 px radius, #274563, every 116 px from (9, 9), inside one group that moves as a whole.
static void build_scenes(void)
{
    lv_obj_t *screen = lv_screen_active();
    lv_obj_set_style_bg_color(screen, lv_color_hex(0x102038), 0);
    lv_obj_set_style_bg_opa(screen, LV_OPA_COVER, 0);
    lv_obj_remove_flag(screen, LV_OBJ_FLAG_SCROLLABLE);

    s_disk = new_rectangle(screen, 64, LV_RADIUS_CIRCLE, 0xffe04b);
    s_group = lv_obj_create(screen);
    lv_obj_remove_style_all(s_group);
    lv_obj_set_size(s_group, PANEL_SIDE, PANEL_SIDE);
    for (int i = 0; i < 16; i++) {
        lv_obj_t *rect = new_rectangle(s_group, 100, 16, 0x274563);
        lv_obj_set_pos(rect, 9 + (i % 4) * 116, 9 + (i / 4) * 116);
    }
}

static void show_scene(enum scene scene)
{
    display_lock();
    if (scene == SCENE_DISK) {
        lv_obj_remove_flag(s_disk, LV_OBJ_FLAG_HIDDEN);
        lv_obj_add_flag(s_group, LV_OBJ_FLAG_HIDDEN);
    } else {
        lv_obj_add_flag(s_disk, LV_OBJ_FLAG_HIDDEN);
        lv_obj_remove_flag(s_group, LV_OBJ_FLAG_HIDDEN);
    }
    display_unlock();
}

// Positions follow the elapsed time, not the frame count: a = 2 pi (ms mod 2000) / 2000.
static void move_scene(enum scene scene)
{
    uint32_t ms = (uint32_t)(esp_timer_get_time() / 1000) % PHASE_PERIOD_MS;
    float angle = 2.0f * (float)M_PI * (float)ms / PHASE_PERIOD_MS;
    float cosine = cosf(angle);
    float sine = sinf(angle);
    display_lock();
    if (scene == SCENE_DISK) {
        lv_obj_set_pos(s_disk, lroundf(233.0f + 120.0f * cosine - 32.0f), lroundf(233.0f + 120.0f * sine - 32.0f));
    } else {
        lv_obj_set_pos(s_group, lroundf(40.0f * cosine), lroundf(40.0f * sine));
    }
    display_unlock();
}

static size_t internal_free(void)
{
    return heap_caps_get_free_size(MALLOC_CAP_INTERNAL);
}

struct window {
    int64_t start_us;
    uint32_t frames;
    uint64_t render_us;
    uint64_t transfer_us;
};

// One pass of the loop: moves the scene, gives the display a turn, then reads the counters. The
// free internal heap is sampled after each pass that ended a frame.
static void step(enum scene scene, struct window *window, size_t *min_free)
{
    move_scene(scene);
    vTaskDelay(1);
    uint32_t frames;
    uint64_t render_us;
    uint64_t transfer_us;
    display_take(&frames, &render_us, &transfer_us);
    if (frames > 0) {
        window->frames += frames;
        window->render_us += render_us;
        window->transfer_us += transfer_us;
        size_t free_now = internal_free();
        if (free_now < *min_free) {
            *min_free = free_now;
        }
    }
}

// One second that is not counted, then three windows of at least five seconds.
static void measure(enum scene scene, bool radios, size_t *min_free)
{
    show_scene(scene);
    struct window window = {0};
    int64_t settled = esp_timer_get_time() + SETTLE_US;
    while (esp_timer_get_time() < settled) {
        step(scene, &window, min_free);
    }
    window = (struct window){.start_us = esp_timer_get_time()};
    uint32_t done = 0;
    while (done < WINDOWS) {
        step(scene, &window, min_free);
        int64_t now = esp_timer_get_time();
        if (window.frames == 0 || now - window.start_us < WINDOW_US) {
            continue;
        }
        double fps = (double)window.frames * 1e6 / (double)(now - window.start_us);
        printf("BILAN fps lang=c config=" CONFIG_NAME " scene=%s radios=%d fps=%.2f render_us=%llu transfer_us=%llu\n",
               SCENE_NAMES[scene], radios, fps, (unsigned long long)(window.render_us / window.frames),
               (unsigned long long)(window.transfer_us / window.frames));
        window = (struct window){.start_us = now};
        done++;
    }
}

// Heap use only (allocated bytes), task stacks included, not static data. The PSRAM figure holds
// the frame buffers.
static void print_memory(bool radios, size_t min_free)
{
    multi_heap_info_t internal;
    multi_heap_info_t external;
    heap_caps_get_info(&internal, MALLOC_CAP_INTERNAL);
    heap_caps_get_info(&external, MALLOC_CAP_SPIRAM);
    printf("BILAN mem lang=c config=" CONFIG_NAME " radios=%d int_used=%u int_free=%u int_min_free=%u psram_used=%u\n",
           radios, (unsigned)internal.total_allocated_bytes, (unsigned)internal_free(), (unsigned)min_free,
           (unsigned)external.total_allocated_bytes);
}

static void run_pass(bool radios)
{
    size_t min_free = internal_free();
    measure(SCENE_DISK, radios, &min_free);
    measure(SCENE_GRID, radios, &min_free);
    print_memory(radios, min_free);
}

#if CONFIG_BILAN_RADIOS
static void start_radios(void)
{
    esp_err_t ble = radios_start_ble();
    uint16_t networks = 0;
    esp_err_t wifi = radios_start_wifi(&networks);
    printf("BILAN radio ble=%s wifi=%s networks=%u\n", ble == ESP_OK ? "ok" : "error",
           wifi == ESP_OK ? "ok" : "error", (unsigned)networks);
    // Internal memory may be too short for a DMA bounce buffer once the radios are up.
    printf("BILAN info dma_largest=%u\n",
           (unsigned)heap_caps_get_largest_free_block(MALLOC_CAP_INTERNAL | MALLOC_CAP_DMA));
}
#endif

void app_main(void)
{
    // The amplifier stays off.
    gpio_set_direction(AMPLIFIER_PIN, GPIO_MODE_OUTPUT);
    gpio_set_level(AMPLIFIER_PIN, 0);

    if (!display_start()) {
        for (;;) {
            printf("BILAN error display\n");
            vTaskDelay(pdMS_TO_TICKS(1000));
        }
    }
    display_lock();
    build_scenes();
    display_unlock();

    run_pass(false);
#if CONFIG_BILAN_RADIOS
    start_radios();
    run_pass(true);
#endif
    printf("BILAN done\n");
    vTaskDelay(portMAX_DELAY);
}
