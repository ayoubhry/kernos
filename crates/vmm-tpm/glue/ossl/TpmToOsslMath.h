// Grands nombres et courbes elliptiques de src/math.rs.

#ifndef MATH_LIB_DEFINED
#define MATH_LIB_DEFINED

#define MATH_LIB_OSSL

#define SYMMETRIC_ALIGNMENT RADIX_BYTES

// Comme `CurveRef` dans src/math.rs.
typedef struct
{
    const ECC_CURVE_DATA *C;
} KERNOS_CURVE;

typedef KERNOS_CURVE *bigCurve;

#define AccessCurveData(E) ((E)->C)
#define CURVE_INITIALIZED(name, initializer)       \
    KERNOS_CURVE _##name = {GetCurveData(initializer)}; \
    bigCurve name = _##name.C ? &_##name : NULL
#define CURVE_FREE(name)

#define MathLibSimulationEnd()

#endif // MATH_LIB_DEFINED
