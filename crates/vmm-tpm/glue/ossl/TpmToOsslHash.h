// Empreintes calculées par src/hash.rs, sous les noms attendus d'OpenSSL.

#ifndef HASH_LIB_DEFINED
#define HASH_LIB_DEFINED

#define HASH_LIB_OSSL

#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define HASH_ALIGNMENT RADIX_BYTES

// Même disposition que `State` dans src/hash.rs.
typedef struct
{
    uint64_t words[8];
    uint64_t length;
    uint8_t block[128];
} KERNOS_HASH;

#define tpmHashStateSHA1_t KERNOS_HASH
#define tpmHashStateSHA256_t KERNOS_HASH
#define tpmHashStateSHA384_t KERNOS_HASH
#define tpmHashStateSHA512_t KERNOS_HASH

#ifdef _CRYPT_HASH_C_

typedef BYTE *PBYTE;
typedef const BYTE *PCBYTE;

#define HASH_START_METHOD_DEF void(HASH_START_METHOD)(PANY_HASH_STATE state)
#define HASH_START(hashState) ((hashState)->def->method.start)(&(hashState)->state);

#define HASH_DATA_METHOD_DEF \
    void(HASH_DATA_METHOD)(PANY_HASH_STATE state, PCBYTE buffer, size_t size)
#define HASH_DATA(hashState, dInSize, dIn) \
    ((hashState)->def->method.data)(&(hashState)->state, dIn, dInSize)

#define HASH_END_METHOD_DEF void(HASH_END_METHOD)(BYTE * buffer, PANY_HASH_STATE state)
#define HASH_END(hashState, buffer) \
    ((hashState)->def->method.end)(buffer, &(hashState)->state)

#define HASH_STATE_COPY_METHOD_DEF \
    void(HASH_STATE_COPY_METHOD)(PANY_HASH_STATE to, PCANY_HASH_STATE from, size_t size)
#define HASH_STATE_COPY(hashStateOut, hashStateIn)                                  \
    ((hashStateIn)->def->method.copy)(&(hashStateOut)->state, &(hashStateIn)->state, \
                                      (hashStateIn)->def->contextSize)

#define HASH_STATE_EXPORT_METHOD_DEF \
    void(HASH_STATE_EXPORT_METHOD)(BYTE * to, PCANY_HASH_STATE from, size_t size)
#define HASH_STATE_EXPORT(to, hashStateFrom)                                       \
    ((hashStateFrom)->def->method.copyOut)(&(((BYTE *)(to))[offsetof(HASH_STATE, state)]), \
                                           &(hashStateFrom)->state,                \
                                           (hashStateFrom)->def->contextSize)

#define HASH_STATE_IMPORT_METHOD_DEF \
    void(HASH_STATE_IMPORT_METHOD)(PANY_HASH_STATE to, const BYTE *from, size_t size)
#define HASH_STATE_IMPORT(hashStateTo, from)                                       \
    ((hashStateTo)->def->method.copyIn)(&(hashStateTo)->state,                     \
                                        &(((const BYTE *)(from))[offsetof(HASH_STATE, state)]), \
                                        (hashStateTo)->def->contextSize)

#define KERNOS_HASH_FUNCTIONS(NAME)                                       \
    void kernos_##NAME##_start(KERNOS_HASH *state);                       \
    void kernos_##NAME##_data(KERNOS_HASH *state, const void *, size_t);  \
    void kernos_##NAME##_end(uint8_t *digest, KERNOS_HASH *state);
KERNOS_HASH_FUNCTIONS(sha1)
KERNOS_HASH_FUNCTIONS(sha256)
KERNOS_HASH_FUNCTIONS(sha384)

#define tpmHashStart_SHA1 kernos_sha1_start
#define tpmHashData_SHA1 kernos_sha1_data
#define tpmHashEnd_SHA1 kernos_sha1_end
#define tpmHashStateCopy_SHA1 memcpy
#define tpmHashStateExport_SHA1 memcpy
#define tpmHashStateImport_SHA1 memcpy
#define tpmHashStart_SHA256 kernos_sha256_start
#define tpmHashData_SHA256 kernos_sha256_data
#define tpmHashEnd_SHA256 kernos_sha256_end
#define tpmHashStateCopy_SHA256 memcpy
#define tpmHashStateExport_SHA256 memcpy
#define tpmHashStateImport_SHA256 memcpy
#define tpmHashStart_SHA384 kernos_sha384_start
#define tpmHashData_SHA384 kernos_sha384_data
#define tpmHashEnd_SHA384 kernos_sha384_end
#define tpmHashStateCopy_SHA384 memcpy
#define tpmHashStateExport_SHA384 memcpy
#define tpmHashStateImport_SHA384 memcpy

#endif // _CRYPT_HASH_C_

#define LibHashInit()
#define HashLibSimulationEnd()

#endif // HASH_LIB_DEFINED
