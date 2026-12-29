/* Copyright (C) 2026 heydemoura */
#include "avcap.h"
#include "log.h"
#include <dlfcn.h>
#include <limits.h>
#include <stdatomic.h>
#include <string.h>
#include <unistd.h>

#define AVCAP_INVALID ((int)0x81950001)
#define AVCAP_EMPTY ((int)0x81950002)
#define AVCAP_OVERRUN ((int)0x81950004)

/* One payload for every firmware. libSceAvcap2 copies a fixed-size request:
 * 0x2e0 bytes up to 13.20, 0x2e8 from 13.40 on, where one field was added ahead
 * of the image group and everything after it moved by eight. The libraries of
 * 13.40, 13.42, 13.60 and 14.23 agree on the longer request. */
#define AVCAP_PARAM_MAX  0x2e8
#define AVCAP_PARAM_SIZE (0x2e0 + g_shift)
#define AVCAP_RATE_SIZE  (0xe0 + g_shift)
#define AVCAP_KIND_OFF   (0x1a0 + g_shift)
#define AVCAP_IMAGE_OFF  (0x1e8 + g_shift)
#define AVCAP_IMAGE_DESC (0x1f0 + g_shift)
#define AVCAP_WIDTH_OFF  (0x208 + g_shift)
#define AVCAP_HEIGHT_OFF (0x20c + g_shift)
#define AVCAP_PASTE_OFF  (0x218 + g_shift)
#define AVCAP_MODE_OFF   (0x2a0 + g_shift)
#define AVCAP_MASK_OFF   (0x2a4 + g_shift)
static unsigned g_shift = 8;
static uint32_t g_firmware;

void avcap_set_firmware(uint32_t version) {
  g_firmware = version;
  g_shift = version && version < 0x13400000u ? 0 : 8;
}

static void *g_lib, *g_ipmi, *g_video;
static int g_initialized, g_err;
static int (*p_Initialize)(void), (*p_Terminate)(void);
static int (*p_OpenVideo)(void **, void *, int);
static int (*p_Start)(void *), (*p_Stop)(void *), (*p_Close)(void *);
static int (*p_ReadVideo)(void *, void *, uint64_t, void *, int);
static int (*p_GetVideoOutMode)(int *);
static int (*p_GetHeaders)(void *, void *);
static int (*p_RequestKeyFrame)(void *);
static void *g_kernel;
static uint64_t (*p_ReadTsc)(void);
static uint64_t g_tsc_frequency, g_source_origin, g_target_origin;
static int g_clock_set;
static void *g_ra_lib;
static int (*p_RaSet)(int, void (*)(int,int,void *), void *);
static int (*p_RaCheck)(int, const char *);
static int (*p_RaState)(int, const char *, void *, int);
static int (*p_RaClear)(int);
static int g_ra_registered, g_ra_owned;
static atomic_int g_ra_event, g_ra_resource, g_ra_wait_running;
static uint8_t g_headers[264];
static size_t g_headers_len;
#define VIDEO_RESOURCE 0xb4
#define VIDEO_RESOURCE_4K 0xb6

static void resource_callback(int id, int event, void *info) {
  if (id != atomic_load(&g_ra_resource) || event != 1 || !info) return;
  /* The completion includes up to five 32-byte state names. Match both the
   * resource and requested state so a late RUNNING cannot finish a STOP wait. */
  const uint8_t *result = info;
  uint32_t count;
  memcpy(&count, result + 4, sizeof(count));
  if (count > 5) return;
  const char *expected = atomic_load(&g_ra_wait_running) ? "RUNNING" : "STOP";
  for (uint32_t i=0; i<count; ++i) {
    if (!strncmp((const char *)result + 0x18 + i*0x20, expected, 0x20)) {
      atomic_store(&g_ra_event, *result == 1 ? 1 : -1);
      return;
    }
  }
}
static int resource_wait(void) {
  /* A 4K allocation can renegotiate other media resources. On the console it
   * takes longer than the one-second wait sufficient for the smaller tap. */
  for (unsigned i=0; i<3000; ++i) {
    int event = atomic_load(&g_ra_event);
    if (event) return event > 0 ? 0 : (int)0x81950008;
    usleep(5000);
  }
  return (int)0x81950008;
}
static void resource_release(void) {
  if (g_ra_owned) {
    atomic_store(&g_ra_wait_running, 0);
    atomic_store(&g_ra_event, 0);
    int resource = atomic_load(&g_ra_resource);
    int r = p_RaState(resource, "STOP", NULL, getpid());
    if (r >= 0) r = resource_wait();
    LOG("avcap: ResourceArbitrator 0x%x STOP -> 0x%x", resource, r);
    if (r >= 0) g_ra_owned = 0;
  }
}
static int resource_acquire(int resource) {
  /* Do not replace an allocation whose release has not completed. */
  if (g_ra_owned) {
    resource_release();
    if (g_ra_owned) return (int)0x81950008;
  }
  if (!g_ra_lib) {
    g_ra_lib = dlopen("libSceResourceArbitrator.sprx", RTLD_NOW | RTLD_GLOBAL);
    if (!g_ra_lib) return -1;
    p_RaSet = dlsym(g_ra_lib, "sceResourceArbitratorSetCallback");
    p_RaCheck = dlsym(g_ra_lib, "sceResourceArbitratorIsExecutable");
    p_RaState = dlsym(g_ra_lib, "sceResourceArbitratorChangeState");
    p_RaClear = dlsym(g_ra_lib, "sceResourceArbitratorClearCallback");
  }
  if (!p_RaSet || !p_RaCheck || !p_RaState || !p_RaClear) return -1;
  atomic_store(&g_ra_resource, resource);
  int registered_bit = resource == VIDEO_RESOURCE_4K ? 2 : 1;
  int r;
  /* Callback registration belongs to the client lifetime, not each capture.
   * Repeated clear/register cycles can block inside the firmware on a switch. */
  if (!(g_ra_registered & registered_bit)) {
    r = p_RaSet(resource, resource_callback, NULL);
    LOG("avcap: ResourceArbitrator 0x%x SetCallback -> 0x%x", resource, r);
    if (r < 0) return r;
    g_ra_registered |= registered_bit;
  }
  r = p_RaCheck(resource, "RUNNING");
  LOG("avcap: ResourceArbitrator 0x%x IsExecutable(RUNNING) -> %d", resource, r);
  /* Only 1 is the observed executable result. In particular, 2 does not
   * establish that this client already owns a RUNNING resource. */
  if (r != 1) return r < 0 ? r : (int)0x81950008;
  {
    atomic_store(&g_ra_wait_running, 1);
    atomic_store(&g_ra_event, 0);
    r = p_RaState(resource, "RUNNING", NULL, getpid());
    LOG("avcap: ResourceArbitrator 0x%x ChangeState(RUNNING) -> 0x%x", resource, r);
    if (r < 0) { resource_release(); return r; }
    g_ra_owned = 1;
    r = resource_wait();
    LOG("avcap: ResourceArbitrator 0x%x RUNNING wait -> 0x%x", resource, r);
    if (r < 0) { resource_release(); return r; }
  }
  LOG("avcap: ResourceArbitrator 0x%x RUNNING", resource);
  return 0;
}

int avcap_last_error(void) { return g_err; }
int avcap_resource_id(void) { return g_video ? atomic_load(&g_ra_resource) : -1; }

static void *resolve(const char *name) {
  void *p = dlsym(g_lib, name);
  if (!p) LOG("avcap: missing %s: %s", name, dlerror());
  return p;
}

int avcap_load(void) {
  if (g_lib) return 0;
  /* Avcap2 imports Ipmi; load its dependency before resolving the wrapper. */
  g_ipmi = dlopen("libSceIpmi.sprx", RTLD_NOW | RTLD_GLOBAL);
  if (!g_ipmi) { LOG("avcap: Ipmi load failed: %s", dlerror()); return g_err = -1; }
  g_lib = dlopen("libSceAvcap2.sprx", RTLD_NOW | RTLD_GLOBAL);
  if (!g_lib) { LOG("avcap: load failed: %s", dlerror()); return g_err = -1; }
  p_Initialize = resolve("sceAvcap2Initialize");
  p_Terminate = resolve("sceAvcap2Terminate");
  p_OpenVideo = resolve("sceAvcap2OpenVideo");
  p_Start = resolve("sceAvcap2Start");
  p_Stop = resolve("sceAvcap2Stop");
  p_Close = resolve("sceAvcap2Close");
  p_ReadVideo = resolve("sceAvcap2ReadVideo");
  p_GetVideoOutMode = resolve("sceAvcap2GetVideoOutMode");
  p_GetHeaders = resolve("sceAvcap2GetNonVclNalUnitStream");
  p_RequestKeyFrame = resolve("sceAvcap2RequestKeyFrame");
  g_kernel = dlopen("libkernel.sprx", RTLD_NOW | RTLD_GLOBAL);
  p_ReadTsc = g_kernel ? dlsym(g_kernel, "sceKernelReadTsc") : NULL;
  uint64_t (*frequency)(void) = g_kernel ? dlsym(g_kernel, "sceKernelGetTscFrequency") : NULL;
  g_tsc_frequency = frequency ? frequency() : 0;
  if (!p_Initialize || !p_Terminate || !p_OpenVideo || !p_Start ||
      !p_Stop || !p_Close || !p_ReadVideo || !p_GetVideoOutMode || !p_GetHeaders ||
      !p_RequestKeyFrame || !p_ReadTsc || !g_tsc_frequency) {
    dlclose(g_lib); g_lib = NULL; return g_err = -1;
  }
  return g_err = 0;
}

int avcap_init(void) {
  if (g_initialized) return 0;
  if (!g_lib && avcap_load() < 0) return g_err;
  int r = p_Initialize();
  LOG("avcap: Initialize -> 0x%x", r);
  if (r >= 0) g_initialized = 1;
  g_err = r;
  return r < 0 ? r : 0;
}

static void set32(uint8_t *p, size_t off, uint32_t value) {
  memcpy(p + off, &value, sizeof(value));
}
static uint32_t read32(const uint8_t *p, size_t off) {
  uint32_t value; memcpy(&value, p + off, sizeof(value)); return value;
}

/* Firmware profiles are taken from the dump-derived PBS catalog. 13.20 uses
 * a 0x2e0 request with the image/mask groups eight bytes earlier than 13.60.
 * Both use the proven synthetic kind-zero mode group. */
static void video_params(uint8_t p[AVCAP_PARAM_MAX], const avcap_config *cfg, int mode,
                         unsigned resolution, int resource) {
  const unsigned sizes[][2] = {
    {0,AVCAP_PARAM_SIZE},{8,0x28},{0x30,0x58},{0x38,0x18},{0x50,0x10},
    {0x60,0x18},{0x88,0x30},{0xb8,AVCAP_RATE_SIZE},{0xc0,0x20},{0xe0,0x20},
    {0x100,0x20},{0x120,0x18},
    {AVCAP_IMAGE_OFF,0xf8},{AVCAP_IMAGE_DESC,0x28},{AVCAP_PASTE_OFF,0x88},
    {AVCAP_MASK_OFF+4,0x10},{AVCAP_MASK_OFF+0x14,0x10}
  };
  memset(p, 0, AVCAP_PARAM_MAX);
  for (size_t i=0; i<sizeof(sizes)/sizeof(sizes[0]); ++i)
    set32(p, sizes[i][0], sizes[i][1]);
  set32(p, 0x14, 2); /* Remote Play source */
  set32(p, 0x18, resolution);
  set32(p, 0x1c, cfg->fps == 60);
  set32(p, 0x24, 0); /* AVC */
  set32(p, 0x28, (uint32_t)resource); /* active ResourceArbitrator ID */
  set32(p, 0x40, 1); set32(p, 0x44, 245760u/(unsigned)cfg->fps/60u);
  set32(p, 0x48, 1); set32(p, 0x4c, 1400*8);
  /* The reference-picture budget participates in native AVC level selection.
   * Nine 4K pictures would force level 6.0; four fit level 5.1/5.2 at 30/60 Hz. */
  set32(p, 0x58, 1); set32(p, 0x5c, cfg->height >= 2160 ? 4 : 9); set32(p, 0x68, 1);
  uint32_t bps = (uint32_t)cfg->bitrate * 1000u;
  set32(p, 0xc8, (uint32_t)((float)bps/1.12f)); set32(p, 0xcc, bps);
  uint32_t frame_bits = (uint32_t)((uint64_t)bps*1001u/((unsigned)cfg->fps*1000u));
  set32(p, 0xd0, frame_bits); set32(p, 0xd4, 35);
  set32(p, 0xd8, 0x33);
  /* A picture above this budget makes the encoder skip the next ones: with one
   * picture's share of the bitrate, every key picture lost its successor. */
  set32(p, 0x108, 1); set32(p, 0x10c, 0x100000); set32(p, 0x128, 1); set32(p, 0x12c, 25);
  /* Firmware 13.60 uses the expanded image descriptor and explicit geometry. */
  set32(p, AVCAP_WIDTH_OFF, (uint32_t)cfg->width);
  set32(p, AVCAP_HEIGHT_OFF, (uint32_t)cfg->height);
  memset(p+AVCAP_PASTE_OFF, 0, 0x88);
  set32(p, AVCAP_PASTE_OFF, 0x88);
  memset(p+AVCAP_PASTE_OFF+8, 0xff, 0x80);
  set32(p, AVCAP_MODE_OFF, (uint32_t)mode);
  set32(p, AVCAP_MASK_OFF, 2);
  set32(p, AVCAP_MASK_OFF+4, 0x10);
  set32(p, AVCAP_MASK_OFF+0xc, 1); p[AVCAP_MASK_OFF+0x10] = 1;
  set32(p, AVCAP_MASK_OFF+0x14, 0x10); p[AVCAP_MASK_OFF+0x1c] = 1;
  set32(p, AVCAP_MASK_OFF+0x20, 110);
}

/* Gives the date of the last vertical blank. Nothing is ever displayed through it. */
static int g_display = -1;
static int (*p_VblankStatus)(int, void *);
#define OUTPUT_120HZ 15
static int display_open_120hz(void) {
  void *lib = dlopen("libSceVideoOut.sprx", RTLD_NOW | RTLD_GLOBAL);
  int (*open)(int, int, int, const void *) = lib ? dlsym(lib, "sceVideoOutOpen") : NULL;
  p_VblankStatus = lib ? dlsym(lib, "sceVideoOutGetVblankStatus") : NULL;
  if (!open || !p_VblankStatus) { LOG("avcap: no VideoOut"); return -1; }
  LOG("avcap: opening VideoOut");
  g_display = open(0xff, 0, 0, NULL);
  LOG("avcap: VideoOutOpen -> 0x%x", g_display);
  int (*supported)(int, int, void *, void *, int) = dlsym(lib, "sceVideoOutIsOutputSupported");
  int (*configure)(int, int, void *, void *, int) = dlsym(lib, "sceVideoOutConfigureOutput");
  /* Busy (0x80290009) when a game already owns the output. */
  if (g_display < 0 || !supported || !configure) return -1;
  LOG("avcap: 120 Hz output supported by the screen -> 0x%x", supported(g_display, OUTPUT_120HZ, NULL, NULL, 0));
  LOG("avcap: asking for a 120 Hz output");
  int r = configure(g_display, OUTPUT_120HZ, NULL, NULL, 0);
  LOG("avcap: 120 Hz output -> 0x%x", r);
  /* A mode change during the capture breaks it: let the output settle first. */
  if (r >= 0) usleep(3000000);
  return r;
}
static void display_close(void) {
  if (g_display < 0) return;
  void *lib = dlopen("libSceVideoOut.sprx", RTLD_NOW | RTLD_GLOBAL);
  int (*close)(int) = lib ? dlsym(lib, "sceVideoOutClose") : NULL;
  if (close) LOG("avcap: VideoOutClose -> 0x%x", close(g_display));
  g_display = -1;
}
static int64_t since_vblank(void) {
  uint64_t status[8] = {0}; /* count, process time, tsc, reserved */
  if (g_display < 0 || p_VblankStatus(g_display, status) < 0 || !status[2]) return -1;
  uint64_t now = p_ReadTsc();
  return now < status[2] ? -1 : (int64_t)((__uint128_t)(now - status[2]) * 1000000u / g_tsc_frequency);
}
/* The output rate decides how long the capture lasts, so it belongs in the log. */
static void log_output_rate(void) {
  static uint64_t first[8];
  static unsigned pictures;
  uint64_t now[8] = {0};
  if (g_display < 0 || pictures > 120 || p_VblankStatus(g_display, now) < 0) return;
  if (!pictures) memcpy(first, now, sizeof(first));
  if (pictures++ == 120 && now[2] > first[2])
    LOG("avcap: video output at %.2f Hz", (double)(now[0] - first[0]) * (double)g_tsc_frequency / (double)(now[2] - first[2]));
}

int avcap_open(const avcap_config *cfg) {
  static const struct { int w,h; unsigned code; } resolutions[] = {
    {640,360,1},{960,540,2},{1280,720,3},{1920,1080,4},
    {2560,1440,5},{3840,2160,6}
  };
  if (!cfg || !g_initialized || g_video ||
      (cfg->fps != 30 && cfg->fps != 60) || cfg->bitrate <= 0 ||
      (unsigned)cfg->bitrate > UINT32_MAX/1000u) return g_err = AVCAP_INVALID;
  unsigned resolution = 0;
  for (size_t i=0; i<sizeof(resolutions)/sizeof(resolutions[0]); ++i)
    if (cfg->width == resolutions[i].w && cfg->height == resolutions[i].h)
      resolution = resolutions[i].code;
  if (!resolution) return g_err = AVCAP_INVALID;
  /* Stay away from the video output otherwise: it belongs to the running game. */
  static int asked;
  if (cfg->hz120 && !asked++ && display_open_120hz() < 0) LOG("120HZ REFUSED");
  int mode = -1;
  int r = p_GetVideoOutMode(&mode);
  LOG("avcap: GetVideoOutMode -> 0x%x mode=0x%x", r, mode);
  if (r < 0) return g_err = r;
  /* Firmware's RemotePlay 4K allocation requests a scaninType=3 tap. The
   * default resource guarantees only 1080p; higher modes need the larger tap. */
  int resource = resolution >= 5 ? VIDEO_RESOURCE_4K : VIDEO_RESOURCE;
  r = resource_acquire(resource);
  if (r < 0) return g_err = r;
  uint8_t params[AVCAP_PARAM_MAX];
  video_params(params, cfg, mode, resolution, resource);
  LOG("avcap: firmware 0x%08x OpenVideo request size=0x%x kind=%u image=0x%x %ux%u paste=0x%x mode=0x%x RA=0x%x",
      g_firmware, AVCAP_PARAM_SIZE, read32(params, AVCAP_KIND_OFF),
      read32(params, AVCAP_IMAGE_OFF), read32(params, AVCAP_WIDTH_OFF),
      read32(params, AVCAP_HEIGHT_OFF), read32(params, AVCAP_PASTE_OFF),
      read32(params, AVCAP_MODE_OFF), resource);
  void *handle = NULL;
  r = p_OpenVideo(&handle, params, 0);
  LOG("avcap: OpenVideo %dx%d@%d %d kbps mode=0x%x -> 0x%x", cfg->width,
      cfg->height, cfg->fps, cfg->bitrate, mode, r);
  if (r < 0) { resource_release(); return g_err = r; }
  if (!handle) { resource_release(); return g_err = -1; }
  uint8_t headers[0x1a8] = {0};
  set32(headers, 0, sizeof(headers));
  r = p_GetHeaders(handle, headers);
  g_headers_len = 0;
  if (r >= 0) {
    const size_t offsets[] = {0x10, 0x98};
    for (unsigned i=0; i<2; ++i) {
      uint64_t len;
      memcpy(&len, headers+offsets[i], sizeof(len));
      if (!len || len > 128 || (headers[offsets[i]+8]&31) != 7+i) {
        r = AVCAP_INVALID; break;
      }
      memcpy(g_headers+g_headers_len, "\0\0\0\1", 4);
      g_headers_len += 4;
      memcpy(g_headers+g_headers_len, headers+offsets[i]+8, (size_t)len);
      g_headers_len += (size_t)len;
    }
  }
  LOG("avcap: NonVcl headers -> 0x%x (%zu bytes)", r, g_headers_len);
  if (r < 0) { LOG("avcap: Close after open failure -> 0x%x", p_Close(handle)); resource_release(); g_headers_len=0; return g_err=r; }
  r = p_Start(handle);
  LOG("avcap: Start -> 0x%x", r);
  if (r < 0) { LOG("avcap: Close after open failure -> 0x%x", p_Close(handle)); resource_release(); return g_err = r; }
  g_video = handle;
  return g_err = 0;
}

static int video_timestamp(uint64_t ticks, uint64_t *us) {
  __int128 mapped = (__int128)g_target_origin + (__int128)ticks - g_source_origin;
  if (mapped < 0 || mapped > UINT64_MAX) return -1;
  __uint128_t converted = (__uint128_t)mapped * 1000000u / 240000u;
  if (converted > UINT64_MAX) return -1;
  *us = (uint64_t)converted;
  return 0;
}
static int has_idr(const uint8_t *p, size_t n) {
  for (size_t i=0; i+3<n; ++i)
    if (p[i]==0 && p[i+1]==0 && p[i+2]==1 && (p[i+3]&31)==5) return 1;
  return 0;
}

int avcap_read_video(uint8_t *buf, size_t size, avcap_frame *fr) {
  if (!g_video || !buf || !size || !fr) return g_err = AVCAP_INVALID;
  uint8_t info[0x80] = {0};
  int r = p_ReadVideo(g_video, buf, size, info, 1); /* nonblocking */
  if (r == 0 || r == AVCAP_EMPTY || r == AVCAP_OVERRUN) return 0;
  if (r < 0) return g_err = r;
  if ((size_t)r > size) return g_err = AVCAP_INVALID;
  uint64_t pts, dts;
  memcpy(&pts, info+8, 8); memcpy(&dts, info+0x10, 8);
  fr->since_vblank_us = since_vblank();
  uint32_t capture_us; memcpy(&capture_us, info+0x50, 4);
  fr->capture_us = capture_us;
  log_output_rate();
  uint64_t now_ticks = (uint64_t)((__uint128_t)p_ReadTsc() * 240000u / g_tsc_frequency);
  fr->delay_us = (int64_t)(now_ticks - pts) / 240 * 1000 + (int64_t)(now_ticks - pts) % 240 * 1000 / 240;
  /* Some encoder modes retain a media counter while their device is idle.
   * Anchor the first presentation timestamp to current TSC for every session,
   * then preserve native cadence and PTS/DTS spacing. This prevents a resolution
   * switch from leaving video seconds behind audio. First-frame delivery has
   * an unmeasured capture/encode delay; it is not a precise latency calibration. */
  if (!g_clock_set) {
    if (!p_ReadTsc || !g_tsc_frequency) return g_err = AVCAP_INVALID;
    __uint128_t target = (__uint128_t)p_ReadTsc() * 240000u / g_tsc_frequency;
    if (target > UINT64_MAX) return g_err = AVCAP_INVALID;
    g_source_origin = pts; g_target_origin = (uint64_t)target;
    g_clock_set = 1;
  }
  if (video_timestamp(pts, &fr->pts_us) || video_timestamp(dts, &fr->dts_us))
    return g_err = AVCAP_INVALID;
  fr->len = (size_t)r;
  fr->keyframe = has_idr(buf, fr->len);
  /* The encoder emits slice NALs only. Repeat native SPS/PPS at each IDR so
   * the transport can initialize and late viewers can decode independently. */
  if (fr->keyframe && g_headers_len) {
    if (size-fr->len < g_headers_len) return g_err = AVCAP_INVALID;
    memmove(buf+g_headers_len, buf, fr->len);
    memcpy(buf, g_headers, g_headers_len);
    fr->len += g_headers_len;
  }
  g_err = 0;
  return 1;
}

int avcap_request_keyframe(void) {
  if (!g_video) return AVCAP_INVALID;
  int r = p_RequestKeyFrame(g_video);
  if (r < 0) { LOG("avcap: on-demand RequestKeyFrame -> 0x%x", r); return r; }
  return 0;
}

void avcap_close(void) {
  if (g_video) {
    LOG("avcap: Stop -> 0x%x", p_Stop(g_video));
    LOG("avcap: Close -> 0x%x", p_Close(g_video));
    g_video = NULL;
  }
  g_headers_len = 0;
  g_clock_set = 0;
  resource_release();
}
void avcap_terminate(void) {
  avcap_close();
  display_close();
  if (g_ra_registered & 1) p_RaClear(VIDEO_RESOURCE);
  if (g_ra_registered & 2) p_RaClear(VIDEO_RESOURCE_4K);
  g_ra_registered = 0;
  if (g_initialized) { p_Terminate(); g_initialized = 0; }
}
