// Une empreinte en cours désigne son calcul par une adresse, qui change à chaque
// lancement du programme.

#define OBJECT_C // donne accès à s_objects
#include "Tpm.h"

static void find_method(HASH_STATE *state)
{
    state->def = CryptGetHashDef(state->hashAlg);
}

void kernos_tpm_repair(void)
{
    for (int i = 0; i < MAX_LOADED_OBJECTS; i++)
    {
        HASH_OBJECT *object = (HASH_OBJECT *)&s_objects[i];
        if (!object->attributes.occupied)
            continue;
        if (object->attributes.hmacSeq)
            find_method(&object->state.hmacState.hashState);
        else if (object->attributes.hashSeq || object->attributes.eventSeq)
            for (int j = 0; j < HASH_COUNT; j++)
                find_method(&object->state.hashState[j]);
    }
}
