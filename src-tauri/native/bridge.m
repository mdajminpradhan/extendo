// Native layer: virtual displays (private CGVirtualDisplay), ScreenCaptureKit capture,
// VideoToolbox hardware H.264 encoding, permissions and login item.
#import <AppKit/AppKit.h>
#import <CoreMedia/CoreMedia.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <ServiceManagement/ServiceManagement.h>
#import <SystemConfiguration/SystemConfiguration.h>
#import <VideoToolbox/VideoToolbox.h>
#import <mach/mach_time.h>
#include <stdatomic.h>

#import "CGVirtualDisplay.h"
#import "bridge.h"

// MARK: - helpers

static char *dup_cstr(NSString *s) {
    const char *u = s.UTF8String ?: "";
    size_t n = strlen(u) + 1;
    char *out = malloc(n);
    memcpy(out, u, n);
    return out;
}

void ext_free_string(char *s) { free(s); }

static uint64_t now_us(void) {
    static mach_timebase_info_data_t tb;
    if (tb.denom == 0) mach_timebase_info(&tb);
    return mach_absolute_time() * tb.numer / tb.denom / 1000;
}

// MARK: - virtual displays

static NSMutableDictionary<NSNumber *, CGVirtualDisplay *> *g_displays;
static dispatch_queue_t g_vd_queue;

static void vd_init(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        g_displays = [NSMutableDictionary new];
        g_vd_queue = dispatch_queue_create("extendo.vd", DISPATCH_QUEUE_SERIAL);
    });
}

bool ext_vd_available(void) {
    return NSClassFromString(@"CGVirtualDisplay") != nil &&
           NSClassFromString(@"CGVirtualDisplayDescriptor") != nil &&
           NSClassFromString(@"CGVirtualDisplaySettings") != nil &&
           NSClassFromString(@"CGVirtualDisplayMode") != nil;
}

static CGVirtualDisplaySettings *vd_settings(uint32_t w, uint32_t h, uint32_t refresh, bool hidpi) {
    CGVirtualDisplaySettings *s = [[NSClassFromString(@"CGVirtualDisplaySettings") alloc] init];
    s.hiDPI = hidpi ? 1 : 0;
    Class M = NSClassFromString(@"CGVirtualDisplayMode");
    NSMutableArray *modes = [NSMutableArray new];
    // With hiDPI the system derives a "looks like WxH" mode from the 2x pixel mode.
    if (hidpi) [modes addObject:[[M alloc] initWithWidth:w * 2 height:h * 2 refreshRate:refresh]];
    [modes addObject:[[M alloc] initWithWidth:w height:h refreshRate:refresh]];
    s.modes = modes;
    return s;
}

// Pick the mode that looks like w x h (backed by 2x pixels when hidpi) and make it current.
static bool vd_select_mode(CGDirectDisplayID did, uint32_t w, uint32_t h, bool hidpi) {
    for (int attempt = 0; attempt < 40; attempt++) {
        NSDictionary *opts = @{(__bridge NSString *)kCGDisplayShowDuplicateLowResolutionModes : @YES};
        CFArrayRef modes = CGDisplayCopyAllDisplayModes(did, (__bridge CFDictionaryRef)opts);
        CGDisplayModeRef pick = NULL;
        if (modes) {
            for (CFIndex i = 0; i < CFArrayGetCount(modes); i++) {
                CGDisplayModeRef m = (CGDisplayModeRef)CFArrayGetValueAtIndex(modes, i);
                size_t pw = CGDisplayModeGetPixelWidth(m);
                if (CGDisplayModeGetWidth(m) == w && CGDisplayModeGetHeight(m) == h &&
                    pw == (hidpi ? w * 2 : w)) {
                    pick = CGDisplayModeRetain(m);
                    break;
                }
            }
            CFRelease(modes);
        }
        if (pick) {
            CGDisplayModeRef cur = CGDisplayCopyDisplayMode(did);
            bool same = cur && CGDisplayModeGetWidth(cur) == w &&
                        CGDisplayModeGetPixelWidth(cur) == CGDisplayModeGetPixelWidth(pick);
            if (cur) CGDisplayModeRelease(cur);
            bool ok = true;
            if (!same) {
                CGDisplayConfigRef cfg;
                ok = CGBeginDisplayConfiguration(&cfg) == kCGErrorSuccess;
                if (ok) {
                    CGConfigureDisplayWithDisplayMode(cfg, did, pick, NULL);
                    ok = CGCompleteDisplayConfiguration(cfg, kCGConfigurePermanently) == kCGErrorSuccess;
                }
            }
            CGDisplayModeRelease(pick);
            return ok;
        }
        usleep(50 * 1000); // modes show up asynchronously after creation
    }
    return false;
}

uint32_t ext_vd_create(const char *name, uint32_t serial, uint32_t width, uint32_t height,
                       uint32_t refresh, bool hidpi) {
    if (!ext_vd_available()) return 0;
    vd_init();
    NSString *nm = [NSString stringWithUTF8String:name ?: "Extendo"];
    __block uint32_t result = 0;
    dispatch_sync(g_vd_queue, ^{
        CGVirtualDisplayDescriptor *d = [[NSClassFromString(@"CGVirtualDisplayDescriptor") alloc] init];
        [d setDispatchQueue:g_vd_queue];
        d.name = nm;
        uint32_t scale = hidpi ? 2 : 1;
        d.maxPixelsWide = width * scale;
        d.maxPixelsHigh = height * scale;
        // ~110 logical ppi so macOS picks sensible defaults.
        d.sizeInMillimeters = CGSizeMake(width * 25.4 / 110.0, height * 25.4 / 110.0);
        d.vendorID = 0xE7D0;
        d.productID = 0x0001;
        d.serialNum = serial;
        d.whitePoint = CGPointMake(0.3125, 0.3291);
        d.redPrimary = CGPointMake(0.6797, 0.3203);
        d.greenPrimary = CGPointMake(0.2559, 0.6983);
        d.bluePrimary = CGPointMake(0.1494, 0.0557);
        d.terminationHandler = ^(id a, CGVirtualDisplay *b) {};
        CGVirtualDisplay *vd = [[NSClassFromString(@"CGVirtualDisplay") alloc] initWithDescriptor:d];
        if (!vd || vd.displayID == 0) return;
        if (![vd applySettings:vd_settings(width, height, refresh, hidpi)]) return;
        g_displays[@(vd.displayID)] = vd;
        result = vd.displayID;
    });
    if (result) vd_select_mode(result, width, height, hidpi);
    return result;
}

bool ext_vd_apply(uint32_t display_id, uint32_t width, uint32_t height, uint32_t refresh, bool hidpi) {
    vd_init();
    __block bool ok = false;
    dispatch_sync(g_vd_queue, ^{
        CGVirtualDisplay *vd = g_displays[@(display_id)];
        if (vd) ok = [vd applySettings:vd_settings(width, height, refresh, hidpi)];
    });
    if (ok) ok = vd_select_mode(display_id, width, height, hidpi);
    return ok;
}

void ext_vd_destroy(uint32_t display_id) {
    vd_init();
    dispatch_sync(g_vd_queue, ^{ [g_displays removeObjectForKey:@(display_id)]; });
}

void ext_vd_destroy_all(void) {
    vd_init();
    dispatch_sync(g_vd_queue, ^{ [g_displays removeAllObjects]; });
}

char *ext_list_displays(void) {
    vd_init();
    __block NSSet *ours;
    dispatch_sync(g_vd_queue, ^{ ours = [NSSet setWithArray:g_displays.allKeys]; });
    CGDirectDisplayID ids[32];
    uint32_t n = 0;
    CGGetOnlineDisplayList(32, ids, &n);
    NSMutableArray *out = [NSMutableArray new];
    for (uint32_t i = 0; i < n; i++) {
        CGDirectDisplayID did = ids[i];
        CGDisplayModeRef m = CGDisplayCopyDisplayMode(did);
        NSUInteger w = m ? CGDisplayModeGetWidth(m) : CGDisplayPixelsWide(did);
        NSUInteger h = m ? CGDisplayModeGetHeight(m) : CGDisplayPixelsHigh(did);
        NSUInteger pw = m ? CGDisplayModeGetPixelWidth(m) : w;
        NSUInteger ph = m ? CGDisplayModeGetPixelHeight(m) : h;
        double hz = m ? CGDisplayModeGetRefreshRate(m) : 0;
        if (m) CGDisplayModeRelease(m);
        [out addObject:@{
            @"id" : @(did),
            @"width" : @(w), @"height" : @(h),
            @"pixelWidth" : @(pw), @"pixelHeight" : @(ph),
            @"refresh" : @(hz),
            // @YES/@NO so NSJSONSerialization emits true/false (not 1/0).
            @"builtin" : CGDisplayIsBuiltin(did) ? @YES : @NO,
            @"main" : CGDisplayIsMain(did) ? @YES : @NO,
            @"asleep" : CGDisplayIsAsleep(did) ? @YES : @NO,
            @"virtual" : [ours containsObject:@(did)] ? @YES : @NO,
        }];
    }
    NSData *json = [NSJSONSerialization dataWithJSONObject:out options:0 error:nil];
    return dup_cstr([[NSString alloc] initWithData:json encoding:NSUTF8StringEncoding]);
}

char *ext_local_hostname(void) {
    CFStringRef name = SCDynamicStoreCopyLocalHostName(NULL);
    NSString *s = name ? [NSString stringWithFormat:@"%@.local", (__bridge NSString *)name] : @"";
    if (name) CFRelease(name);
    return dup_cstr(s);
}

// MARK: - permissions / misc

bool ext_screen_permission_preflight(void) { return CGPreflightScreenCaptureAccess(); }
bool ext_screen_permission_request(void) { return CGRequestScreenCaptureAccess(); }

void ext_open_privacy_settings(void) {
    NSURL *u = [NSURL URLWithString:
        @"x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"];
    [[NSWorkspace sharedWorkspace] openURL:u];
}

void ext_open_path(const char *path) {
    NSString *p = [NSString stringWithUTF8String:path];
    NSURL *u = [p hasPrefix:@"http"] ? [NSURL URLWithString:p] : [NSURL fileURLWithPath:p];
    [[NSWorkspace sharedWorkspace] openURL:u];
}

int32_t ext_login_item_status(void) {
    switch (SMAppService.mainAppService.status) {
        case SMAppServiceStatusEnabled: return 1;
        case SMAppServiceStatusRequiresApproval: return 2;
        case SMAppServiceStatusNotFound: return 3;
        default: return 0;
    }
}

bool ext_login_item_set(bool enabled) {
    NSError *err = nil;
    if (enabled) [SMAppService.mainAppService registerAndReturnError:&err];
    else [SMAppService.mainAppService unregisterAndReturnError:&err];
    return err == nil;
}

// MARK: - capture + encode

static void emit_annexb(CMSampleBufferRef sb, ext_frame_cb cb, void *ctx, uint32_t enc_us);

@interface ExtStream : NSObject <SCStreamOutput, SCStreamDelegate>
@end

@implementation ExtStream {
@public
    SCStream *_stream;
    dispatch_queue_t _queue;
    VTCompressionSessionRef _vt;
    int32_t _vtW, _vtH;
    bool _vtHigh;
    ExtStreamConfig _cfg;
    ext_frame_cb _cb;
    ext_event_cb _ev;
    void *_ctx;
    CVPixelBufferRef _last;
    uint64_t _lastEncodeUs;
    uint64_t _lastCaptureUs;
    int _refines;
    atomic_bool _forceKey;
    bool _stopped;
}

static SCStreamConfiguration *sc_config(const ExtStreamConfig *c) {
    SCStreamConfiguration *sc = [SCStreamConfiguration new];
    sc.width = c->width;
    sc.height = c->height;
    sc.minimumFrameInterval = CMTimeMake(1, (int32_t)MAX(c->fps, 1));
    sc.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
    sc.queueDepth = 3;
    sc.showsCursor = YES;
    sc.capturesAudio = NO;
    sc.colorSpaceName = kCGColorSpaceSRGB;
    sc.scalesToFit = YES;
    return sc;
}

- (void)destroyEncoder {
    if (_vt) {
        VTCompressionSessionCompleteFrames(_vt, kCMTimeInvalid);
        VTCompressionSessionInvalidate(_vt);
        CFRelease(_vt);
        _vt = NULL;
    }
}

- (void)applyRate {
    if (!_vt) return;
    int32_t bps = (int32_t)_cfg.bitrate_bps;
    VTSessionSetProperty(_vt, kVTCompressionPropertyKey_AverageBitRate, (__bridge CFNumberRef)@(bps));
    // Cap bursts at 1.5x average over one second.
    NSArray *limits = @[ @((int64_t)bps * 3 / 2 / 8), @1.0 ];
    VTSessionSetProperty(_vt, kVTCompressionPropertyKey_DataRateLimits, (__bridge CFArrayRef)limits);
    VTSessionSetProperty(_vt, kVTCompressionPropertyKey_ExpectedFrameRate, (__bridge CFNumberRef)@(_cfg.fps));
    if (_cfg.keyframe_interval_s > 0) {
        VTSessionSetProperty(_vt, kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
                             (__bridge CFNumberRef)@(_cfg.keyframe_interval_s));
        VTSessionSetProperty(_vt, kVTCompressionPropertyKey_MaxKeyFrameInterval,
                             (__bridge CFNumberRef)@(_cfg.keyframe_interval_s * _cfg.fps));
    } else {
        // Effectively infinite GOP; keyframes come from PLI/FIR requests.
        VTSessionSetProperty(_vt, kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, (__bridge CFNumberRef)@(3600));
        VTSessionSetProperty(_vt, kVTCompressionPropertyKey_MaxKeyFrameInterval, (__bridge CFNumberRef)@(INT32_MAX));
    }
}

- (bool)createEncoderW:(int32_t)w h:(int32_t)h {
    [self destroyEncoder];
    // Low-latency hardware encoding needs Apple Silicon or a recent Intel chip; older Macs get
    // whatever they have, down to the software encoder.
    NSArray<NSDictionary *> *specs = @[
        @{(__bridge NSString *)kVTVideoEncoderSpecification_EnableLowLatencyRateControl : @YES,
          (__bridge NSString *)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder : @YES},
        @{(__bridge NSString *)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder : @YES},
        @{(__bridge NSString *)kVTVideoEncoderSpecification_EnableLowLatencyRateControl : @YES},
        @{},
    ];
    OSStatus st = noErr;
    for (NSDictionary *spec in specs) {
        _vt = NULL;
        st = VTCompressionSessionCreate(NULL, w, h, kCMVideoCodecType_H264, (__bridge CFDictionaryRef)spec, NULL, NULL,
                                        NULL, NULL, &_vt);
        if (st == noErr && _vt) break;
    }
    if (st != noErr || !_vt) {
        _vt = NULL;
        [self emit:1 msg:[NSString stringWithFormat:@"VTCompressionSessionCreate failed (%d)", (int)st]];
        return false;
    }
    _vtW = w;
    _vtH = h;
    _vtHigh = _cfg.high_profile;
    VTSessionSetProperty(_vt, kVTCompressionPropertyKey_RealTime, kCFBooleanTrue);
    VTSessionSetProperty(_vt, kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse);
    VTSessionSetProperty(_vt, kVTCompressionPropertyKey_ProfileLevel,
                         _vtHigh ? kVTProfileLevel_H264_ConstrainedHigh_AutoLevel
                                 : kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel);
    VTSessionSetProperty(_vt, kVTCompressionPropertyKey_MaxFrameDelayCount, (__bridge CFNumberRef)@0);
    [self applyRate];
    VTCompressionSessionPrepareToEncodeFrames(_vt);
    atomic_store(&_forceKey, true);
    return true;
}

- (void)emit:(int32_t)code msg:(NSString *)msg {
    if (_stopped || !_ev) return;
    _ev(_ctx, code, msg.UTF8String);
}

// Runs on _queue.
- (void)encode:(CVPixelBufferRef)pb pts:(CMTime)pts {
    if (_stopped) return;
    int32_t w = (int32_t)CVPixelBufferGetWidth(pb), h = (int32_t)CVPixelBufferGetHeight(pb);
    if (!_vt || w != _vtW || h != _vtH || _vtHigh != _cfg.high_profile) {
        if (![self createEncoderW:w h:h]) return;
    }
    NSDictionary *props = nil;
    if (atomic_exchange(&_forceKey, false))
        props = @{(__bridge NSString *)kVTEncodeFrameOptionKey_ForceKeyFrame : @YES};
    uint64_t t0 = now_us();
    _lastEncodeUs = t0;
    ext_frame_cb cb = _cb;
    void *ctx = _ctx;
    ExtStream *weakSelf = self;
    VTCompressionSessionEncodeFrameWithOutputHandler(
        _vt, pb, pts, kCMTimeInvalid, (__bridge CFDictionaryRef)props, NULL,
        ^(OSStatus status, VTEncodeInfoFlags flags, CMSampleBufferRef sb) {
            if (status != noErr || !sb || weakSelf->_stopped) return;
            uint32_t enc = (uint32_t)(now_us() - t0);
            emit_annexb(sb, cb, ctx, enc);
        });
}

static void emit_annexb(CMSampleBufferRef sb, ext_frame_cb cb, void *ctx, uint32_t enc_us) {
    static const uint8_t sc[4] = {0, 0, 0, 1};
    bool key = true;
    CFArrayRef atts = CMSampleBufferGetSampleAttachmentsArray(sb, false);
    if (atts && CFArrayGetCount(atts) > 0) {
        CFDictionaryRef a = CFArrayGetValueAtIndex(atts, 0);
        key = !CFDictionaryContainsKey(a, kCMSampleAttachmentKey_NotSync);
    }
    NSMutableData *out = [NSMutableData dataWithCapacity:64 * 1024];
    CMFormatDescriptionRef fd = CMSampleBufferGetFormatDescription(sb);
    int nalLen = 4;
    if (key && fd) {
        size_t count = 0;
        CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fd, 0, NULL, NULL, &count, &nalLen);
        for (size_t i = 0; i < count; i++) {
            const uint8_t *p;
            size_t n;
            if (CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fd, i, &p, &n, NULL, NULL) == noErr) {
                [out appendBytes:sc length:4];
                [out appendBytes:p length:n];
            }
        }
    }
    CMBlockBufferRef bb = CMSampleBufferGetDataBuffer(sb);
    size_t total = 0;
    char *base = NULL;
    if (!bb || CMBlockBufferGetDataPointer(bb, 0, NULL, &total, &base) != noErr) return;
    size_t off = 0;
    while (off + nalLen <= total) {
        uint32_t n = 0;
        for (int i = 0; i < nalLen; i++) n = (n << 8) | (uint8_t)base[off + i];
        off += nalLen;
        if (off + n > total) break;
        [out appendBytes:sc length:4];
        [out appendBytes:base + off length:n];
        off += n;
    }
    CMTime pts = CMSampleBufferGetPresentationTimeStamp(sb);
    int64_t pts_us = (int64_t)(CMTimeGetSeconds(pts) * 1e6);
    cb(ctx, out.bytes, out.length, pts_us, key, enc_us);
}

- (void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sb ofType:(SCStreamOutputType)type {
    if (type != SCStreamOutputTypeScreen || _stopped) return;
    CFArrayRef atts = CMSampleBufferGetSampleAttachmentsArray(sb, false);
    if (!atts || CFArrayGetCount(atts) == 0) return;
    NSDictionary *a = (__bridge NSDictionary *)CFArrayGetValueAtIndex(atts, 0);
    if ([a[SCStreamFrameInfoStatus] integerValue] != SCFrameStatusComplete) return;
    CVPixelBufferRef pb = CMSampleBufferGetImageBuffer(sb);
    if (!pb) return;
    if (_last) CVPixelBufferRelease(_last);
    _last = CVPixelBufferRetain(pb);
    _lastCaptureUs = now_us();
    _refines = 0;
    [self encode:pb pts:CMSampleBufferGetPresentationTimeStamp(sb)];
    [self scheduleRefine];
}

// ScreenCaptureKit stops delivering frames when the screen is static, which would freeze the
// viewer on a frame encoded during motion (often soft). Re-encode the still frame a few times
// so the low-latency encoder refines it to full sharpness.
- (void)scheduleRefine {
    uint64_t stamp = _lastCaptureUs;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 200 * NSEC_PER_MSEC), _queue, ^{
        if (self->_stopped || !self->_last || self->_lastCaptureUs != stamp || self->_refines >= 4) return;
        self->_refines++;
        [self encode:self->_last pts:CMTimeMake((int64_t)now_us(), 1000000)];
        [self scheduleRefine];
    });
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    NSString *msg = error.localizedDescription ?: @"capture stopped";
    dispatch_async(_queue, ^{ [self emit:1 msg:msg]; });
}

@end

static SCDisplay *find_display(uint32_t display_id, NSString **err) {
    for (int attempt = 0; attempt < 15; attempt++) {
        __block SCShareableContent *content = nil;
        __block NSError *e = nil;
        dispatch_semaphore_t sem = dispatch_semaphore_create(0);
        [SCShareableContent getShareableContentExcludingDesktopWindows:YES
                                                   onScreenWindowsOnly:YES
                                                     completionHandler:^(SCShareableContent *c, NSError *er) {
            content = c;
            e = er;
            dispatch_semaphore_signal(sem);
        }];
        dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC));
        if (e) {
            *err = e.localizedDescription;
            return nil;
        }
        for (SCDisplay *d in content.displays)
            if (d.displayID == display_id) return d;
        usleep(200 * 1000); // a just-created virtual display can take a moment to appear
    }
    *err = @"display not found by ScreenCaptureKit";
    return nil;
}

void *ext_stream_start(uint32_t display_id, const ExtStreamConfig *cfg, ext_frame_cb cb,
                       ext_event_cb ev, void *ctx) {
    NSString *err = nil;
    SCDisplay *disp = find_display(display_id, &err);
    if (!disp) {
        if (ev) ev(ctx, 1, (err ?: @"display not found").UTF8String);
        return NULL;
    }
    ExtStream *s = [ExtStream new];
    s->_cfg = *cfg;
    s->_cb = cb;
    s->_ev = ev;
    s->_ctx = ctx;
    atomic_store(&s->_forceKey, true);
    s->_queue = dispatch_queue_create("extendo.capture", dispatch_queue_attr_make_with_qos_class(
                                                             DISPATCH_QUEUE_SERIAL, QOS_CLASS_USER_INTERACTIVE, 0));
    SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:disp excludingWindows:@[]];
    s->_stream = [[SCStream alloc] initWithFilter:filter configuration:sc_config(cfg) delegate:s];
    NSError *e = nil;
    if (![s->_stream addStreamOutput:s type:SCStreamOutputTypeScreen sampleHandlerQueue:s->_queue error:&e]) {
        if (ev) ev(ctx, 1, e.localizedDescription.UTF8String);
        return NULL;
    }
    __block NSError *startErr = nil;
    dispatch_semaphore_t sem = dispatch_semaphore_create(0);
    [s->_stream startCaptureWithCompletionHandler:^(NSError *er) {
        startErr = er;
        dispatch_semaphore_signal(sem);
    }];
    dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC));
    if (startErr) {
        if (ev) ev(ctx, 1, startErr.localizedDescription.UTF8String);
        return NULL;
    }
    return (__bridge_retained void *)s;
}

void ext_stream_update(void *handle, const ExtStreamConfig *cfg) {
    ExtStream *s = (__bridge ExtStream *)handle;
    ExtStreamConfig c = *cfg;
    dispatch_async(s->_queue, ^{
        bool dims = c.width != s->_cfg.width || c.height != s->_cfg.height || c.fps != s->_cfg.fps;
        s->_cfg = c;
        [s applyRate];
        if (dims) [s->_stream updateConfiguration:sc_config(&c) completionHandler:^(NSError *e) {}];
    });
}

void ext_stream_force_keyframe(void *handle) {
    ExtStream *s = (__bridge ExtStream *)handle;
    atomic_store(&s->_forceKey, true);
    // A static desktop produces no frames, so re-encode the last one to deliver the keyframe.
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 60 * NSEC_PER_MSEC), s->_queue, ^{
        if (s->_stopped || !s->_last || !atomic_load(&s->_forceKey)) return;
        if (now_us() - s->_lastEncodeUs < 50000) return;
        [s encode:s->_last pts:CMTimeMake((int64_t)now_us(), 1000000)];
    });
}

void ext_stream_stop(void *handle) {
    ExtStream *s = (__bridge_transfer ExtStream *)handle;
    dispatch_semaphore_t sem = dispatch_semaphore_create(0);
    [s->_stream stopCaptureWithCompletionHandler:^(NSError *e) { dispatch_semaphore_signal(sem); }];
    dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC));
    dispatch_sync(s->_queue, ^{
        [s destroyEncoder];
        s->_stopped = true;
        if (s->_last) {
            CVPixelBufferRelease(s->_last);
            s->_last = NULL;
        }
    });
}
