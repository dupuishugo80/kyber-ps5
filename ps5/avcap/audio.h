/* Copyright (C) 2026 heydemoura */
#ifndef PS5HS_AUDIO_H
#define PS5HS_AUDIO_H

#include <stddef.h>
#include <stdint.h>

#define AUDIO_SAMPLE_RATE 48000
#define AUDIO_CHANNELS 2
#define AUDIO_FRAME_SAMPLES 1024
#define AUDIO_PCM_FLOATS (AUDIO_FRAME_SAMPLES * AUDIO_CHANNELS)

typedef struct audio_capture audio_capture;

/* The caller owns sceAvcap2Initialize/Terminate and must keep the service
 * initialized until all video and audio handles have closed. These functions
 * open/start and stop/close only their own handle. resource_id must remain
 * RUNNING until audio closes (production shares avcap_resource_id()). */
audio_capture *audio_capture_open(int resource_id);
void audio_capture_close(audio_capture *capture);
/* 1024 float32 stereo frames, 0 for empty/overrun, negative on failure.
 * pcm must have AUDIO_PCM_FLOATS elements. pts_us is the capture timestamp. */
int audio_capture_read(audio_capture *capture, float *pcm, uint64_t *pts_us);

#endif
