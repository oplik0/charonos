// C ABI over the pure text functions of the real vcard_store.cpp.

#include "nvs.h"
#include "cdc_hal/IRtc.h"

#include "mod_vcard/src/vcard_store.cpp"

esp_err_t nvs_open(const char*, nvs_open_mode_t, nvs_handle_t* h) { *h = 1; return ESP_OK; }
void nvs_close(nvs_handle_t) {}
esp_err_t nvs_commit(nvs_handle_t) { return ESP_OK; }
esp_err_t nvs_get_str(nvs_handle_t, const char*, char*, size_t*) { return ESP_ERR_NVS_NOT_FOUND; }
esp_err_t nvs_set_str(nvs_handle_t, const char*, const char*) { return ESP_OK; }
esp_err_t nvs_get_u32(nvs_handle_t, const char*, uint32_t*) { return ESP_ERR_NVS_NOT_FOUND; }
esp_err_t nvs_set_u32(nvs_handle_t, const char*, uint32_t) { return ESP_OK; }
esp_err_t nvs_erase_key(nvs_handle_t, const char*) { return ESP_OK; }

extern "C" {

/// Stored form of a card. \return its length, or 0 with the reason in \p err.
size_t stock_vcard_prepare(const char* card, size_t len, char* out, char* err, size_t errLen) {
    char tmp[VCARD_MAX_LEN + 1];
    size_t n = 0;
    if (!vcard_prepare(card, len, tmp, &n, err, errLen)) return 0;
    memcpy(out, tmp, n);
    return n;
}

/// Parses a terminated card and writes it into itself and as a new card.
void stock_vcard_rewrite(const char* card, char* edited, size_t* editedLen, char* fresh,
                         size_t* freshLen, size_t cap) {
    vcard_data_t d;
    vcard_parse_to_struct(card, &d);
    *editedLen = vcard_generate_from_struct(&d, card, edited, cap);
    *freshLen = vcard_generate_from_struct(&d, nullptr, fresh, cap);
}

}  // extern "C"
