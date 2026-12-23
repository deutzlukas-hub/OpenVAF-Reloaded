#pragma once

#include "osdi_0_5.h"

/* Out-of-module references (OOMRs) to model-wide parameter values. */
#define ACCESS_FLAG_OOMR 8u
#define ACCESS_FLAG_BIND 16u
#define ACCESS_FLAG_OOMR_EXPORT 32u

typedef struct OsdiOomrBinding {
  void *context;
  union {
    double (*get_real)(void *context);
    int32_t (*get_integer)(void *context);
    const char *(*get_string)(void *context);
  };
} OsdiOomrBinding;

typedef struct OsdiOomrParam {
  const char *name; /* instance.member for imports, member for exports */
  uint32_t type;   /* PARA_TY_REAL, PARA_TY_INT or PARA_TY_STR, without kind flags */
} OsdiOomrParam;

typedef struct OsdiOomr {
  uint32_t num_refs;
  const OsdiOomrParam *refs;
  uint32_t num_exports;
  const OsdiOomrParam *exports;
} OsdiOomr;

/* Optional OSDI 0.5 symbol. Pass the address of a descriptor in this library's
 * OSDI_DESCRIPTORS array. Returns NULL when both tables are empty.
 * The returned record, table and strings are immutable until library unload.
 *
 * Only after successful discovery for this descriptor, call
 * descriptor->access(NULL, model, i, flags) on zero-initialized model storage.
 * Tables have independent IDs. Invalid IDs and combinations return NULL.
 *   ACCESS_FLAG_OOMR | ACCESS_FLAG_BIND: writable OsdiOomrBinding for refs[i].
 *   ACCESS_FLAG_OOMR_EXPORT: borrowed const double *, const int32_t * or
 *     const char *const * for exports[i]. NULL before supplier setup. Read
 *     only after successful setup and before reinitialization.
 * Select the getter matching refs[i].type. Reject mismatched supplier types.
 * A string getter must return a non-NULL NUL-terminated string. The host
 * keeps its bytes immutable and alive while initialized consumers use them.
 * The host owns the context and keeps it valid through the last callback.
 * Each reached read in setup_model or setup_instance calls the getter, or
 * uses the compiled default if unbound. Keep bindings valid through both
 * phases. Callbacks must not unwind. Device evaluation never calls getters.
 * Separate models are required for different bindings.
 */
#ifdef __cplusplus
extern "C" {
#endif
const OsdiOomr *osdi_oomr(const OsdiDescriptor *descriptor);
#ifdef __cplusplus
}
#endif
