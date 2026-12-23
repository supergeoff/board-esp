// The two radios of the measurement program. Neither reads nor writes the flash: the phy, the
// Wi-Fi driver and NimBLE are configured to keep everything in RAM.
#pragma once

#include <stdint.h>

#include "esp_err.h"

// Starts NimBLE and advertises as "bilan", connectable and scannable, every 200 ms, with no GATT
// service. Prints the cause of a failure on a "BILAN error ble" line.
esp_err_t radios_start_ble(void);

// Starts the Wi-Fi as a station in minimum modem sleep, scans once and joins nothing. Gives the
// number of access points found. Prints the cause of a failure on a "BILAN error wifi" line.
esp_err_t radios_start_wifi(uint16_t *networks);
