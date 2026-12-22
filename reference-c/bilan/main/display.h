// The panel and the LVGL display of the measurement program, in the two configurations.
#pragma once

#include <stdint.h>

#include "lvgl.h"

#define PANEL_SIDE 466

// Starts the panel and LVGL. Returns NULL on failure. A background task then runs LVGL.
lv_display_t *display_start(void);

// Every LVGL call outside display.c goes between these two.
void display_lock(void);
void display_unlock(void);

// Gives the frames finished since the last call, with the sums of their render and transfer
// times in microseconds, then clears the counters. A frame is finished when its last transfer is.
// Where rendering and sending overlap, the whole frame counts as render time, minus the final
// wait for the transfer, and the transfer time is 0.
void display_take(uint32_t *frames, uint64_t *render_us, uint64_t *transfer_us);
