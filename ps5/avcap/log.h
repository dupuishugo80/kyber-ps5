#ifndef PROBE_LOG_H
#define PROBE_LOG_H

#include <stdarg.h>
#include <stdio.h>

extern void probe_log(const char *line);

static inline void LOG(const char *fmt, ...) {
  char line[512];
  va_list ap;
  va_start(ap, fmt);
  vsnprintf(line, sizeof(line), fmt, ap);
  va_end(ap);
  probe_log(line);
}

#endif
