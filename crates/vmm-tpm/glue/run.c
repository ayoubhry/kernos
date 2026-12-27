// Une erreur grave quitte la commande en cours par longjmp, interdit en Rust : aucune
// de ses fonctions n'est alors en cours, car elles ne rappellent jamais le TPM.

#include <setjmp.h>
#include <stdint.h>

static jmp_buf s_failure;

void ExecuteCommand(uint32_t request_size, unsigned char *request,
                    uint32_t *response_size, unsigned char **response);
int TPM_Manufacture(int first_time);
void _TPM_Init(void);

void _plat__Fail(void)
{
    longjmp(s_failure, 1);
}

void kernos_tpm_run(uint32_t request_size, unsigned char *request,
                    uint32_t *response_size, unsigned char **response)
{
    // Après une erreur grave, le TPM est en panne : il le répond sans rappeler
    // _plat__Fail.
    setjmp(s_failure);
    ExecuteCommand(request_size, request, response_size, response);
}

int kernos_tpm_manufacture(void)
{
    return setjmp(s_failure) ? 1 : TPM_Manufacture(1);
}

int kernos_tpm_init(void)
{
    if (setjmp(s_failure))
        return 1;
    _TPM_Init();
    return 0;
}
