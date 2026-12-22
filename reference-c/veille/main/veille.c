// C reference for the deep-sleep current of the board.
//
// It puts the board in the state the Rust firmware reaches just before its deep sleep, then
// sleeps, so that both currents can be compared with a multimeter. Every step is logged, and
// every failure is logged without stopping: a silent failure would falsify the comparison.
//
// State to reach: amplifier off (GPIO 46 low), panel in sleep mode, touch controller in reset,
// IMU in power-down, ALDO1 off, GPIO 1 and 2 held high, wake on touch (GPIO 11, low), BOOT
// (GPIO 0, low) and PWR (GPIO 3, high).

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

#include "driver/gpio.h"
#include "driver/i2c_master.h"
#include "driver/rtc_io.h"
#include "driver/spi_master.h"
#include "esp_log.h"
#include "esp_sleep.h"
#include "esp_system.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

static const char *TAG = "veille";

// Pins.
#define PIN_PANEL_RESET GPIO_NUM_1
#define PIN_TOUCH_RESET GPIO_NUM_2
#define PIN_PWR GPIO_NUM_3
#define PIN_BOOT GPIO_NUM_0
#define PIN_TOUCH_IRQ GPIO_NUM_11
#define PIN_I2C_SDA GPIO_NUM_15
#define PIN_I2C_SCL GPIO_NUM_14
#define PIN_SPI_CLK GPIO_NUM_38
#define PIN_SPI_CS GPIO_NUM_12
#define PIN_SPI_DATA GPIO_NUM_4
#define PIN_AMP GPIO_NUM_46

// CO5300 commands.
#define CMD_SLPIN 0x10
#define CMD_SLPOUT 0x11
#define CMD_DISPOFF 0x28

// I2C devices and registers.
#define I2C_TIMEOUT_MS 5
#define AXP2101_ADDRESS 0x34
#define AXP2101_ALDO_ENABLE 0x90 // bit 0 is ALDO1
#define IMU_ADDRESS_HIGH 0x6B
#define IMU_ADDRESS_LOW 0x6A
#define IMU_WHO_AM_I 0x00
#define IMU_ID 0x05
#define IMU_CTRL1 0x02 // bit 0 switches the internal oscillator off
#define IMU_CTRL7 0x08 // sensor enables

// Timing.
#define SLEEP_AFTER_START_MS 10000
#define REST_LIMIT_MS 5000
#define REST_STEP_MS 10
#define REST_STEPS 6

static i2c_master_bus_handle_t i2c_bus;
static spi_device_handle_t panel;

static void delay_ms(uint32_t ms)
{
    vTaskDelay(pdMS_TO_TICKS(ms));
}

static void log_error(const char *what, esp_err_t err)
{
    if (err != ESP_OK) {
        ESP_LOGE(TAG, "%s failed: %s", what, esp_err_to_name(err));
    }
}

static void log_wake_cause(void)
{
    uint32_t causes = esp_sleep_get_wakeup_causes();
    if (causes == 0) {
        ESP_LOGI(TAG, "Wake cause: none (power-on or reset)");
        return;
    }
    if (causes & (1u << ESP_SLEEP_WAKEUP_EXT0)) {
        ESP_LOGI(TAG, "Wake cause: ext0 (PWR, GPIO 3)");
    }
    if (causes & (1u << ESP_SLEEP_WAKEUP_EXT1)) {
        uint64_t pins = esp_sleep_get_ext1_wakeup_status();
        ESP_LOGI(TAG, "Wake cause: ext1, pin mask 0x%llx (bit 0 BOOT, bit 11 touch)",
                 (unsigned long long)pins);
    }
    if (causes & ~((1u << ESP_SLEEP_WAKEUP_EXT0) | (1u << ESP_SLEEP_WAKEUP_EXT1))) {
        ESP_LOGW(TAG, "Wake cause: other, mask 0x%lx", (unsigned long)causes);
    }
}

// Sets a pin as an output at `level`. The level is written before the pad hold is released, so
// the pin never glitches.
static void output_at(gpio_num_t pin, int level)
{
    gpio_config_t config = {
        .pin_bit_mask = 1ULL << pin,
        .mode = GPIO_MODE_OUTPUT,
    };
    log_error("gpio_config", gpio_config(&config));
    log_error("gpio_set_level", gpio_set_level(pin, level));
}

// The previous sleep may have left GPIO 1 and 2 held. Takes them over high, then releases the hold.
static void release_holds(void)
{
    output_at(PIN_PANEL_RESET, 1);
    output_at(PIN_TOUCH_RESET, 1);
    log_error("rtc_gpio_hold_dis(1)", rtc_gpio_hold_dis(PIN_PANEL_RESET));
    log_error("rtc_gpio_hold_dis(2)", rtc_gpio_hold_dis(PIN_TOUCH_RESET));
    ESP_LOGI(TAG, "Holds on GPIO 1 and 2 released");
}

static void amplifier_off(void)
{
    output_at(PIN_AMP, 0);
    ESP_LOGI(TAG, "Amplifier off (GPIO 46 low)");
}

static void pulse_low(gpio_num_t pin)
{
    log_error("gpio_set_level", gpio_set_level(pin, 0));
    delay_ms(10);
    log_error("gpio_set_level", gpio_set_level(pin, 1));
    delay_ms(150);
}

static void panel_command(uint8_t command, uint32_t wait_ms)
{
    // Header of the CO5300 single-line write: opcode 0x02, address 0x00 command 0x00.
    uint8_t frame[4] = {0x02, 0x00, command, 0x00};
    spi_transaction_t transaction = {
        .length = sizeof(frame) * 8,
        .tx_buffer = frame,
    };
    char what[32];
    snprintf(what, sizeof(what), "panel command 0x%02x", command);
    log_error(what, spi_device_polling_transmit(panel, &transaction));
    delay_ms(wait_ms);
}

static void panel_sleep(void)
{
    spi_bus_config_t bus = {
        .mosi_io_num = PIN_SPI_DATA,
        .miso_io_num = -1,
        .sclk_io_num = PIN_SPI_CLK,
        .quadwp_io_num = -1,
        .quadhd_io_num = -1,
        .max_transfer_sz = 16,
    };
    spi_device_interface_config_t device = {
        .clock_speed_hz = 40 * 1000 * 1000,
        .mode = 0,
        .spics_io_num = PIN_SPI_CS,
        .queue_size = 1,
    };
    esp_err_t err = spi_bus_initialize(SPI2_HOST, &bus, SPI_DMA_DISABLED);
    log_error("spi_bus_initialize", err);
    if (err == ESP_OK) {
        log_error("spi_bus_add_device", spi_bus_add_device(SPI2_HOST, &device, &panel));
    }
    if (panel == NULL) {
        ESP_LOGE(TAG, "Panel: no SPI device, sleep commands skipped");
        return;
    }
    // Reset pulse, then sleep out, display off and sleep in.
    pulse_low(PIN_PANEL_RESET);
    panel_command(CMD_SLPOUT, 120);
    panel_command(CMD_DISPOFF, 0);
    panel_command(CMD_SLPIN, 120);
    ESP_LOGI(TAG, "Panel in sleep mode");
}

static void touch_reset(void)
{
    // The controller gets a reset pulse and no sleep command.
    pulse_low(PIN_TOUCH_RESET);
    ESP_LOGI(TAG, "Touch controller reset");
}

static esp_err_t i2c_read(i2c_master_dev_handle_t device, uint8_t reg, uint8_t *value)
{
    return i2c_master_transmit_receive(device, &reg, 1, value, 1, I2C_TIMEOUT_MS);
}

static esp_err_t i2c_write(i2c_master_dev_handle_t device, uint8_t reg, uint8_t value)
{
    uint8_t frame[2] = {reg, value};
    return i2c_master_transmit(device, frame, sizeof(frame), I2C_TIMEOUT_MS);
}

static i2c_master_dev_handle_t add_device(uint8_t address)
{
    i2c_device_config_t config = {
        .dev_addr_length = I2C_ADDR_BIT_LEN_7,
        .device_address = address,
        .scl_speed_hz = 100000,
    };
    i2c_master_dev_handle_t device = NULL;
    log_error("i2c_master_bus_add_device", i2c_master_bus_add_device(i2c_bus, &config, &device));
    return device;
}

// Looks for the IMU at 0x6B, then 0x6A. Returns a handle, or NULL when none answers.
static i2c_master_dev_handle_t find_imu(void)
{
    const uint8_t addresses[] = {IMU_ADDRESS_HIGH, IMU_ADDRESS_LOW};
    for (size_t i = 0; i < sizeof(addresses); i++) {
        i2c_master_dev_handle_t device = add_device(addresses[i]);
        uint8_t id = 0;
        if (device != NULL && i2c_read(device, IMU_WHO_AM_I, &id) == ESP_OK && id == IMU_ID) {
            ESP_LOGI(TAG, "IMU found at 0x%02x", addresses[i]);
            return device;
        }
        if (device != NULL) {
            i2c_master_bus_rm_device(device);
        }
    }
    return NULL;
}

static void imu_power_down(void)
{
    i2c_master_dev_handle_t device = find_imu();
    if (device == NULL) {
        ESP_LOGE(TAG, "IMU: none found at 0x6B or 0x6A");
        return;
    }
    // A previous sleep leaves the oscillator off: clear the bit first, wait, then stop again.
    uint8_t ctrl1 = 0;
    esp_err_t err = i2c_read(device, IMU_CTRL1, &ctrl1);
    log_error("IMU: reading CTRL1", err);
    if (err == ESP_OK && (ctrl1 & 1)) {
        log_error("IMU: clearing the power-down bit", i2c_write(device, IMU_CTRL1, ctrl1 & ~1));
        delay_ms(5);
    }
    log_error("IMU: writing CTRL7", i2c_write(device, IMU_CTRL7, 0x00));
    err = i2c_read(device, IMU_CTRL1, &ctrl1);
    log_error("IMU: reading CTRL1", err);
    if (err == ESP_OK) {
        err = i2c_write(device, IMU_CTRL1, ctrl1 | 1);
        log_error("IMU: setting the power-down bit", err);
        if (err == ESP_OK) {
            ESP_LOGI(TAG, "IMU in power-down");
        }
    }
}

static void aldo1_off(void)
{
    i2c_master_dev_handle_t device = add_device(AXP2101_ADDRESS);
    if (device == NULL) {
        return;
    }
    uint8_t current = 0;
    esp_err_t err = i2c_read(device, AXP2101_ALDO_ENABLE, &current);
    log_error("AXP2101: reading register 0x90", err);
    if (err != ESP_OK) {
        return;
    }
    uint8_t wanted = current & ~1;
    if (wanted != current) {
        err = i2c_write(device, AXP2101_ALDO_ENABLE, wanted);
        log_error("AXP2101: writing register 0x90", err);
        if (err != ESP_OK) {
            return;
        }
    }
    ESP_LOGI(TAG, "ALDO1 off (register 0x90: 0x%02x -> 0x%02x)", current, wanted);
}

static void i2c_peripherals_down(void)
{
    i2c_master_bus_config_t config = {
        .i2c_port = I2C_NUM_1,
        .sda_io_num = PIN_I2C_SDA,
        .scl_io_num = PIN_I2C_SCL,
        .clk_source = I2C_CLK_SRC_DEFAULT,
        .glitch_ignore_cnt = 7,
        .flags.enable_internal_pullup = true,
    };
    esp_err_t err = i2c_new_master_bus(&config, &i2c_bus);
    log_error("i2c_new_master_bus", err);
    if (err != ESP_OK) {
        return;
    }
    imu_power_down();
    aldo1_off();
}

static bool wake_pins_at_rest(void)
{
    // Rest levels: touch (GPIO 11) high, BOOT (GPIO 0) high, PWR (GPIO 3) low.
    return gpio_get_level(PIN_TOUCH_IRQ) == 1 && gpio_get_level(PIN_BOOT) == 1 &&
           gpio_get_level(PIN_PWR) == 0;
}

// Waits until the wake pins rest for 60 ms in a row, as the Rust firmware does. Restarts after
// 5 s, since a pin already at its wake level would end the sleep at once.
static void wait_for_rest(void)
{
    gpio_config_t inputs = {
        .pin_bit_mask = (1ULL << PIN_TOUCH_IRQ) | (1ULL << PIN_BOOT) | (1ULL << PIN_PWR),
        .mode = GPIO_MODE_INPUT,
    };
    log_error("gpio_config", gpio_config(&inputs));
    log_error("gpio_pullup_en(11)", gpio_pullup_en(PIN_TOUCH_IRQ));
    int rested = 0;
    int waited = 0;
    while (rested < REST_STEPS) {
        if (waited >= REST_LIMIT_MS) {
            ESP_LOGE(TAG, "Pins not at rest after 5 s (touch=%d BOOT=%d PWR=%d), restarting",
                     gpio_get_level(PIN_TOUCH_IRQ), gpio_get_level(PIN_BOOT),
                     gpio_get_level(PIN_PWR));
            esp_restart();
        }
        delay_ms(REST_STEP_MS);
        waited += REST_STEP_MS;
        rested = wake_pins_at_rest() ? rested + 1 : 0;
    }
    ESP_LOGI(TAG, "Wake pins at rest after %d ms", waited);
}

// Sleeping with the RTC peripherals domain on keeps the internal pull-up of GPIO 11. ext0 turns
// the domain on by itself when it is left on auto, and it is set explicitly all the same.
static void arm_wake_sources(void)
{
    log_error("rtc_gpio_hold_en(1)", rtc_gpio_hold_en(PIN_PANEL_RESET));
    log_error("rtc_gpio_hold_en(2)", rtc_gpio_hold_en(PIN_TOUCH_RESET));
    log_error("rtc_gpio_init(11)", rtc_gpio_init(PIN_TOUCH_IRQ));
    log_error("rtc_gpio_set_direction(11)",
              rtc_gpio_set_direction(PIN_TOUCH_IRQ, RTC_GPIO_MODE_INPUT_ONLY));
    log_error("rtc_gpio_pulldown_dis(11)", rtc_gpio_pulldown_dis(PIN_TOUCH_IRQ));
    log_error("rtc_gpio_pullup_en(11)", rtc_gpio_pullup_en(PIN_TOUCH_IRQ));
    log_error("esp_sleep_pd_config(RTC_PERIPH)",
              esp_sleep_pd_config(ESP_PD_DOMAIN_RTC_PERIPH, ESP_PD_OPTION_ON));
    log_error("ext1 wakeup",
              esp_sleep_enable_ext1_wakeup_io((1ULL << PIN_BOOT) | (1ULL << PIN_TOUCH_IRQ),
                                              ESP_EXT1_WAKEUP_ANY_LOW));
    log_error("ext0 wakeup", esp_sleep_enable_ext0_wakeup(PIN_PWR, 1));
}

void app_main(void)
{
    log_wake_cause();
    release_holds();

    amplifier_off();
    panel_sleep();
    touch_reset();
    i2c_peripherals_down();

    int64_t elapsed_ms = esp_timer_get_time() / 1000;
    if (elapsed_ms < SLEEP_AFTER_START_MS) {
        delay_ms((uint32_t)(SLEEP_AFTER_START_MS - elapsed_ms));
    }
    wait_for_rest();
    arm_wake_sources();
    ESP_LOGI(TAG, "Entering deep sleep");
    esp_deep_sleep_start();
}
