#pragma once

#ifndef NO_STD
#include <stdint.h>
#endif

/* Optional setup-only extension, independent of the core OSDI version.
 * Include this header explicitly alongside osdi_0_5.h when supporting it.
 */
#define OSDI_RANDOM_MODE_GLOBAL 0
#define OSDI_RANDOM_MODE_INSTANCE 1

/* All entries initially contain null pointers. Before setup, the simulator
 * binds the callbacks. Bindings stay fixed until library unload. A null entry
 * is an error only if called. Seeds are input values only: variable-seed
 * execution/writeback is not supported. All distribution arguments are real,
 * including degrees of freedom and stages.
 */

typedef struct OsdiRandomTable {
    double (*uniform)(int32_t seed, double start, double end, uint32_t mode);
    double (*normal)(int32_t seed, double mean, double deviation, uint32_t mode);
    double (*exponential)(int32_t seed, double mean, uint32_t mode);
    double (*poisson)(int32_t seed, double mean, uint32_t mode);
    double (*chi_square)(int32_t seed, double degrees, uint32_t mode);
    double (*student_t)(int32_t seed, double degrees, uint32_t mode);
    double (*erlang)(int32_t seed, double stages, double mean, uint32_t mode);
} OsdiRandomTable;

/* Random-capable libraries export these two symbols; ordinary libraries need
 * not export them. TABLE_SIZE is a byte count.
 * A loader must reject incomplete metadata or an undersized table before
 * registering the models. An all-null table is valid.
 * TABLE_SIZE must be at least sizeof(OsdiRandomTable); extra bytes are ignored.
 * Table size does not detect changes to callback signatures or semantics.
 */
#ifdef __cplusplus
extern "C" {
#endif
extern const uint32_t OSDI_RANDOM_TABLE_SIZE;
extern OsdiRandomTable OSDI_RANDOM_TABLE;
#ifdef __cplusplus
}
#endif

/* The host establishes nesting-safe, concurrency-isolated active instance/trial
 * context around setup. There is no compiler RNG state or call-site identity.
 * Parameter initializers default to GLOBAL sampling mode. GLOBAL shares the
 * sampled value across referencing instances in a trial; INSTANCE samples per
 * referencing instance. The host manages caching for both modes.
 *
 * Setup checks the distribution arguments before each draw (VAMS-2023 9.13.2).
 * Invalid arguments or a missing callback terminate the affected setup with a
 * fatal error. A bound callback returns the sample directly; no double value
 * is reserved to signal failure.
 * Callback code must remain valid for the lifetime of the loaded model library.
 * Callbacks must not unwind across the C ABI.
 */
