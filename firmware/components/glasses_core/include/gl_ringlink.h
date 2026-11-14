/* Ring link manager (portable, host-tested): the pairing window, the one bonded ring, link state,
 * and the user-visible notices. The BLE glue (ESP32 NimBLE) calls the `gl_ringlink_*` transport hooks
 * and obeys `may_bond` / `forget_pending`; everything decided here is testable without a radio.
 * Semantics: protocol/ring.md §5. */
#ifndef GL_RINGLINK_H
#define GL_RINGLINK_H
#include <stdbool.h>
#include <stdint.h>

#define GL_PAIR_WINDOW_MS 60000u
#define GL_RING_NAME_MAX 16u

enum { GL_RS_NONE = 0, GL_RS_SEARCHING, GL_RS_CONNECTING, GL_RS_CONNECTED, GL_RS_PAIRING_OPEN, GL_RS_PAIRED, GL_RS_PAIR_FAILED, GL_RS_FORGOTTEN, GL_RS_INCOMPATIBLE, GL_RS_HID_LEARNED, GL_RS_HID_LEARN_FAILED };
enum { GL_RR_NONE = 0, GL_RR_TIMEOUT, GL_RR_AUTH_FAILED, GL_RR_WINDOW_CLOSED, GL_RR_INCOMPATIBLE, GL_RR_BOND_LOST, GL_RR_TABLE_FULL };

typedef struct {
    uint8_t state;
    uint8_t battery; /* percent, 255 unknown */
    uint8_t reason;
    uint8_t window_s;
    char name[GL_RING_NAME_MAX + 1];
} gl_ringstatus_t;

typedef struct {
    bool present;
    uint8_t addr_type;
    uint8_t addr[6];
    char name[GL_RING_NAME_MAX + 1];
} gl_bond_t;

typedef struct {
    gl_bond_t bond;
    bool connected, connecting;
    uint8_t battery;
    bool window_open;
    uint32_t window_until;
    bool forget_pending; /* the BLE glue must delete the stored keys, then calls gl_ringlink_forget_done */
    bool bond_dirty;     /* the bond record changed: persist it */
    bool has_notice;
    gl_ringstatus_t notice;
    char pairing_name[GL_RING_NAME_MAX + 1];
} gl_ringlink_t;

void gl_ringlink_init(gl_ringlink_t *l);
void gl_ringlink_set_bond(gl_ringlink_t *l, const gl_bond_t *b); /* from flash at boot, no notice */

/* user actions */
void gl_ringlink_open_window(gl_ringlink_t *l, uint32_t now);
void gl_ringlink_close_window(gl_ringlink_t *l);
void gl_ringlink_forget(gl_ringlink_t *l, uint32_t now);
void gl_ringlink_forget_done(gl_ringlink_t *l);

/* the glue asks before accepting a new bond / pairing request */
bool gl_ringlink_may_bond(const gl_ringlink_t *l, uint32_t now);

/* transport events from the BLE glue */
void gl_ringlink_connecting(gl_ringlink_t *l);
void gl_ringlink_connected(gl_ringlink_t *l);
void gl_ringlink_disconnected(gl_ringlink_t *l);
/* A new peer finished bonding. Ignored (returns false, "window closed" notice) when no window is open. */
bool gl_ringlink_bonded(gl_ringlink_t *l, uint32_t now, uint8_t addr_type, const uint8_t addr[6], const char *name);
void gl_ringlink_pair_failed(gl_ringlink_t *l, uint8_t reason);
void gl_ringlink_incompatible(gl_ringlink_t *l);
void gl_ringlink_battery(gl_ringlink_t *l, uint8_t percent);
void gl_ringlink_tick(gl_ringlink_t *l, uint32_t now);

/* current steady status (never a transient notice) */
void gl_ringlink_status(const gl_ringlink_t *l, uint32_t now, gl_ringstatus_t *out);
/* take the pending transient notice (paired / failed / forgotten / incompatible / window timeout) */
bool gl_ringlink_take_notice(gl_ringlink_t *l, gl_ringstatus_t *out);
/* the text a display or host overlay shows for a status ("Ring paired: <name>", ...); "" = nothing to say */
const char *gl_ringlink_text(const gl_ringstatus_t *s, char *buf, unsigned cap);

#endif
