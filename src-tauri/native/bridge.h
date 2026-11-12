// C ABI between the Rust core and the Objective-C native layer.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct {
    uint32_t width;        // encode width (even)
    uint32_t height;       // encode height (even)
    uint32_t fps;          // 15..60
    uint32_t bitrate_bps;  // average bitrate
    uint32_t keyframe_interval_s; // 0 = only on request
    bool high_profile;     // Constrained High if true, else Constrained Baseline
} ExtStreamConfig;

// data: Annex-B H.264 access unit. Only valid during the call.
typedef void (*ext_frame_cb)(void *ctx, const uint8_t *data, size_t len, int64_t pts_us,
                             bool keyframe, uint32_t encode_us);
// code: 1 = stream stopped with error. msg valid only during the call.
typedef void (*ext_event_cb)(void *ctx, int32_t code, const char *msg);

// Virtual displays. Return CGDirectDisplayID, 0 on failure.
uint32_t ext_vd_create(const char *name, uint32_t serial, uint32_t width, uint32_t height,
                       uint32_t refresh, bool hidpi);
bool ext_vd_apply(uint32_t display_id, uint32_t width, uint32_t height, uint32_t refresh, bool hidpi);
void ext_vd_destroy(uint32_t display_id);
void ext_vd_destroy_all(void);
bool ext_vd_available(void);

// JSON array of online displays. Free with ext_free_string.
char *ext_list_displays(void);
char *ext_local_hostname(void);
void ext_free_string(char *s);

bool ext_screen_permission_preflight(void);
bool ext_screen_permission_request(void);
void ext_open_privacy_settings(void);
void ext_open_path(const char *path);

// 0 = not registered, 1 = enabled, 2 = requires approval, 3 = not found
int32_t ext_login_item_status(void);
bool ext_login_item_set(bool enabled);

// Capture + encode. Returns opaque handle or NULL (error reported through ev).
void *ext_stream_start(uint32_t display_id, const ExtStreamConfig *cfg, ext_frame_cb cb,
                       ext_event_cb ev, void *ctx);
void ext_stream_update(void *stream, const ExtStreamConfig *cfg);
void ext_stream_force_keyframe(void *stream);
// Blocks until no further callbacks will be made.
void ext_stream_stop(void *stream);
