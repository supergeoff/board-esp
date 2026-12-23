// BLE advertising and one Wi-Fi scan, with no call to nvs_, esp_partition_ or esp_flash_ and no
// network name printed. ESP_ERROR_CHECK is not used: a failure is printed, then the program goes on.

#include <stdio.h>

#include "esp_err.h"
#include "esp_event.h"
#include "esp_wifi.h"
#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"
#include "host/ble_hs.h"
#include "nimble/nimble_port.h"
#include "nimble/nimble_port_freertos.h"
#include "radios.h"

#define ADV_NAME "bilan"
// 200 ms in units of 0.625 ms.
#define ADV_INTERVAL_UNITS 320
#define BLE_SYNC_TIMEOUT_MS 5000
#define SCAN_TIMEOUT_MS 10000

static SemaphoreHandle_t s_synced;
static SemaphoreHandle_t s_scan_done;

static esp_err_t fail(const char *radio, const char *step, int code)
{
    printf("BILAN error %s %s %d\n", radio, step, code);
    return ESP_FAIL;
}

static esp_err_t fail_esp(const char *radio, const char *step, esp_err_t err)
{
    printf("BILAN error %s %s %s\n", radio, step, esp_err_to_name(err));
    return ESP_FAIL;
}

static void on_sync(void)
{
    xSemaphoreGive(s_synced);
}

static void on_scan_done(void *arg, esp_event_base_t base, int32_t id, void *data)
{
    xSemaphoreGive(s_scan_done);
}

static void host_task(void *param)
{
    nimble_port_run();
    nimble_port_freertos_deinit();
}

static esp_err_t advertise(void)
{
    uint8_t own_addr_type;
    int rc = ble_hs_id_infer_auto(0, &own_addr_type);
    if (rc != 0) {
        return fail("ble", "address", rc);
    }
    const struct ble_hs_adv_fields fields = {
        .flags = BLE_HS_ADV_F_DISC_GEN | BLE_HS_ADV_F_BREDR_UNSUP,
        .name = (const uint8_t *)ADV_NAME,
        .name_len = sizeof(ADV_NAME) - 1,
        .name_is_complete = 1,
    };
    rc = ble_gap_adv_set_fields(&fields);
    if (rc != 0) {
        return fail("ble", "advertising data", rc);
    }
    // Undirected and connectable (so scannable), general discoverable, the other parameters left
    // at their defaults.
    const struct ble_gap_adv_params params = {
        .conn_mode = BLE_GAP_CONN_MODE_UND,
        .disc_mode = BLE_GAP_DISC_MODE_GEN,
        .itvl_min = ADV_INTERVAL_UNITS,
        .itvl_max = ADV_INTERVAL_UNITS,
    };
    rc = ble_gap_adv_start(own_addr_type, NULL, BLE_HS_FOREVER, &params, NULL, NULL);
    return rc == 0 ? ESP_OK : fail("ble", "advertise", rc);
}

esp_err_t radios_start_ble(void)
{
    s_synced = xSemaphoreCreateBinary();
    if (!s_synced) {
        return fail("ble", "semaphore", 0);
    }
    esp_err_t err = nimble_port_init();
    if (err != ESP_OK) {
        return fail_esp("ble", "controller or host", err);
    }
    ble_hs_cfg.sync_cb = on_sync;
    nimble_port_freertos_init(host_task);
    if (xSemaphoreTake(s_synced, pdMS_TO_TICKS(BLE_SYNC_TIMEOUT_MS)) != pdTRUE) {
        return fail("ble", "host sync timeout", 0);
    }
    return advertise();
}

esp_err_t radios_start_wifi(uint16_t *networks)
{
    *networks = 0;
    // The driver posts its events to the default event loop. No network interface is created.
    esp_err_t err = esp_event_loop_create_default();
    if (err != ESP_OK && err != ESP_ERR_INVALID_STATE) {
        return fail_esp("wifi", "event loop", err);
    }
    wifi_init_config_t config = WIFI_INIT_CONFIG_DEFAULT();
    config.nvs_enable = 0;
    err = esp_wifi_init(&config);
    if (err != ESP_OK) {
        return fail_esp("wifi", "init", err);
    }
    if ((err = esp_wifi_set_storage(WIFI_STORAGE_RAM)) != ESP_OK) {
        return fail_esp("wifi", "storage", err);
    }
    if ((err = esp_wifi_set_mode(WIFI_MODE_STA)) != ESP_OK) {
        return fail_esp("wifi", "mode", err);
    }
    if ((err = esp_wifi_start()) != ESP_OK) {
        return fail_esp("wifi", "start", err);
    }
    // A failure is printed and the run goes on, as in the Rust program.
    if ((err = esp_wifi_set_ps(WIFI_PS_MIN_MODEM)) != ESP_OK) {
        fail_esp("wifi", "power save", err);
    }
    // One scan with the default configuration except the active scan times (10 ms minimum,
    // 20 ms maximum, as esp-radio), ended by WIFI_EVENT_SCAN_DONE or after 10 s.
    s_scan_done = xSemaphoreCreateBinary();
    if (!s_scan_done) {
        return fail("wifi", "semaphore", 0);
    }
    if ((err = esp_event_handler_register(WIFI_EVENT, WIFI_EVENT_SCAN_DONE, on_scan_done, NULL)) != ESP_OK) {
        return fail_esp("wifi", "scan handler", err);
    }
    const wifi_scan_config_t scan = {.scan_time.active = {.min = 10, .max = 20}};
    if ((err = esp_wifi_scan_start(&scan, false)) != ESP_OK) {
        return fail_esp("wifi", "scan", err);
    }
    if (xSemaphoreTake(s_scan_done, pdMS_TO_TICKS(SCAN_TIMEOUT_MS)) != pdTRUE) {
        esp_wifi_scan_stop();
        return fail("wifi", "scan timeout", 0);
    }
    if ((err = esp_wifi_scan_get_ap_num(networks)) != ESP_OK) {
        return fail_esp("wifi", "scan result", err);
    }
    // Drops the list, as the Rust program does with its results.
    esp_wifi_clear_ap_list();
    return ESP_OK;
}
