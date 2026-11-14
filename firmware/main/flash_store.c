#include "flash_store.h"
#include "esp_log.h"
#include "esp_partition.h"

static const char *TAG = "store";
static const esp_partition_t *s_part;
static gl_flash_t s_flash;
static gl_flashstore_t s_store;

static int fl_read(void *c, uint32_t off, void *buf, size_t n) { (void)c; return esp_partition_read(s_part, off, buf, n) == ESP_OK ? 0 : -1; }
/* NOR flash programming only clears bits; gl_store never relies on setting one. */
static int fl_program(void *c, uint32_t off, const void *buf, size_t n) { (void)c; return esp_partition_write(s_part, off, buf, n) == ESP_OK ? 0 : -1; }
static int fl_erase(void *c, uint32_t sector) { (void)c; return esp_partition_erase_range(s_part, sector * 4096u, 4096u) == ESP_OK ? 0 : -1; }

int flash_store_init(gl_store_t *out) {
    s_part = esp_partition_find_first(ESP_PARTITION_TYPE_DATA, (esp_partition_subtype_t)0x40, "gl_store");
    if (!s_part || s_part->size < GL_STORE_SECTORS * 4096u) {
        ESP_LOGE(TAG, "partition gl_store missing or too small");
        return -1;
    }
    s_flash = (gl_flash_t){fl_read, fl_program, fl_erase, 4096u, GL_STORE_SECTORS, NULL};
    gl_flashstore_init(&s_store, &s_flash);
    gl_store_bind(out, &s_store);
    return 0;
}
