#pragma once
#include <stdbool.h>
#include <stdint.h>
#include "esp_err.h"
#include "rc_proto.h"

esp_err_t ring_ble_init(void);
/* Send one ring event over the ring service (if a bonded, encrypted central subscribed) and, for events with a
 * media-key meaning, over the HID profile. Safe to call from any task. */
void ring_ble_send(const rc_event_t *ev);
bool ring_ble_connected(void);
bool ring_ble_bonded(void);
/* Pairing mode: advertise as pairable for 60 s (button held 5 s while disconnected). */
void ring_ble_pairing_mode(void);
/* Forget the bond (button held 10 s while disconnected). */
void ring_ble_forget(void);
/* The scripted-gesture / battery commands from the Control characteristic. */
typedef void (*ring_ctl_cb)(uint8_t cmd, uint8_t arg);
void ring_ble_set_control_cb(ring_ctl_cb cb);
void ring_ble_set_config_cb(void (*cb)(const rc_config_t *));
void ring_ble_set_initial_config(const rc_config_t *c);
