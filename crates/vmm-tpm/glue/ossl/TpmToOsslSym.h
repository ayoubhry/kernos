// Chiffrement AES par src/cipher.rs, sous les noms attendus d'OpenSSL.

#ifndef SYM_LIB_DEFINED
#define SYM_LIB_DEFINED

#define SYM_LIB_OSSL

#include <stdint.h>

// Même disposition que `Key` dans src/cipher.rs.
typedef struct
{
    uint32_t bits;
    uint8_t bytes[32];
} KERNOS_AES_KEY;

// Renvoie toujours 0, comme OpenSSL quand tout va bien.
int kernos_aes_set_key(const uint8_t *bytes, uint32_t bits, KERNOS_AES_KEY *key);
void kernos_aes_encrypt(const uint8_t *in, uint8_t *out, const void *key);
void kernos_aes_decrypt(const uint8_t *in, uint8_t *out, const void *key);

#define SWIZZLE(keySchedule, in, out) \
    (const BYTE *)(in), (BYTE *)(out), (void *)(keySchedule)

typedef void (*TpmCryptSetSymKeyCall_t)(const BYTE *in, BYTE *out, void *keySchedule);

#define SYM_ALIGNMENT RADIX_BYTES

#define TpmCryptSetEncryptKeyAES(key, keySizeInBits, schedule) \
    kernos_aes_set_key((key), (keySizeInBits), (tpmKeyScheduleAES *)(schedule))
#define TpmCryptSetDecryptKeyAES(key, keySizeInBits, schedule) \
    kernos_aes_set_key((key), (keySizeInBits), (tpmKeyScheduleAES *)(schedule))
#define TpmCryptEncryptAES kernos_aes_encrypt
#define TpmCryptDecryptAES kernos_aes_decrypt
#define tpmKeyScheduleAES KERNOS_AES_KEY

typedef union tpmCryptKeySchedule_t tpmCryptKeySchedule_t;

#define SymLibSimulationEnd()

#endif // SYM_LIB_DEFINED
