//! Grands nombres et courbes elliptiques, sous les noms qu'attend le TPM.
//!
//! La durée des calculs dépend des valeurs, clés privées comprises. Qui pourrait la
//! mesurer assez finement est déjà sur l'ordinateur hôte, où l'état du TPM se lit.

use num_bigint::BigUint;

/// En-tête d'un nombre du TPM, suivi de ses mots de 64 bits, du plus faible au plus
/// fort. Même disposition que `bignum_t` dans `BnValues.h`.
#[repr(C)]
pub struct Number {
    allocated: u64,
    size: u64,
}

/// Point d'une courbe, comme `bn_point_t`. Il est à l'infini si `z` est nul.
#[repr(C)]
pub struct Point {
    x: *mut Number,
    y: *mut Number,
    z: *mut Number,
}

/// Comme `ECC_CURVE_DATA`.
#[repr(C)]
pub struct CurveData {
    prime: *const Number,
    order: *const Number,
    cofactor: *const Number,
    a: *const Number,
    b: *const Number,
    base: Point,
}

/// Comme `KERNOS_CURVE` dans `TpmToOsslMath.h`.
#[repr(C)]
pub struct CurveRef(*const CurveData);

/// # Safety
///
/// `number` doit être un nombre valide du TPM.
unsafe fn load(number: *const Number) -> BigUint {
    // SAFETY: `size` mots suivent l'en-tête.
    unsafe {
        let words = number.add(1).cast::<u8>();
        BigUint::from_bytes_le(crate::slice(words, (*number).size as usize * 8))
    }
}

/// Faux si la place manque. Un résultat dont le TPM ne veut pas est nul.
///
/// # Safety
///
/// `number` doit être nul ou un nombre valide du TPM.
unsafe fn store(number: *mut Number, value: &BigUint) -> i32 {
    if number.is_null() {
        return 1;
    }
    let digits = value.to_u64_digits();
    // SAFETY: la place de `allocated` mots suit l'en-tête.
    unsafe {
        let allocated = (*number).allocated as usize;
        if digits.len() > allocated {
            return 0;
        }
        let words = number.add(1).cast::<u64>();
        words.copy_from_nonoverlapping(digits.as_ptr(), digits.len());
        // Rien ne reste d'un résultat précédent, peut-être secret.
        words
            .add(digits.len())
            .write_bytes(0, allocated - digits.len());
        (*number).size = digits.len() as u64;
    }
    1
}

#[unsafe(no_mangle)]
unsafe extern "C" fn BnModMult(
    result: *mut Number,
    a: *const Number,
    b: *const Number,
    modulus: *const Number,
) -> i32 {
    // SAFETY: le TPM ne donne que des nombres valides.
    unsafe {
        let modulus = load(modulus);
        if modulus == BigUint::ZERO {
            return 0;
        }
        store(result, &(load(a) * load(b) % modulus))
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn BnMult(result: *mut Number, a: *const Number, b: *const Number) -> i32 {
    // SAFETY: idem.
    unsafe { store(result, &(load(a) * load(b))) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn BnDiv(
    quotient: *mut Number,
    remainder: *mut Number,
    dividend: *const Number,
    divisor: *const Number,
) -> i32 {
    // SAFETY: idem.
    unsafe {
        let (dividend, divisor) = (load(dividend), load(divisor));
        if divisor == BigUint::ZERO {
            return 0;
        }
        let whole = &dividend / &divisor;
        let rest = dividend - &whole * divisor;
        store(quotient, &whole) & store(remainder, &rest)
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn BnGcd(result: *mut Number, a: *const Number, b: *const Number) -> i32 {
    // SAFETY: idem.
    let (mut a, mut b) = unsafe { (load(a), load(b)) };
    while b != BigUint::ZERO {
        (a, b) = (b.clone(), a % b);
    }
    // SAFETY: idem.
    unsafe { store(result, &a) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn BnModExp(
    result: *mut Number,
    number: *const Number,
    exponent: *const Number,
    modulus: *const Number,
) -> i32 {
    // SAFETY: idem.
    unsafe {
        let modulus = load(modulus);
        if modulus == BigUint::ZERO {
            return 0;
        }
        store(result, &load(number).modpow(&load(exponent), &modulus))
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn BnModInverse(
    result: *mut Number,
    number: *const Number,
    modulus: *const Number,
) -> i32 {
    // SAFETY: idem.
    unsafe {
        let modulus = load(modulus);
        if modulus == BigUint::ZERO {
            return 0;
        }
        match load(number).modinv(&modulus) {
            Some(inverse) => store(result, &inverse),
            None => 0,
        }
    }
}

/// y² = x³ + ax + b, modulo `prime`.
struct Curve {
    prime: BigUint,
    a: BigUint,
}

/// Le point (x/z², y/z³), à l'infini si z est nul : les additions se passent ainsi de
/// divisions, bien plus lentes.
#[derive(Clone)]
struct Jacobian {
    x: BigUint,
    y: BigUint,
    z: BigUint,
}

impl Jacobian {
    fn infinity() -> Self {
        Self {
            x: 1u32.into(),
            y: 1u32.into(),
            z: BigUint::ZERO,
        }
    }

    fn is_infinity(&self) -> bool {
        self.z == BigUint::ZERO
    }
}

impl Curve {
    /// # Safety
    ///
    /// `data` doit décrire une courbe du TPM.
    unsafe fn load(data: *const CurveData) -> Self {
        // SAFETY: ce sont les constantes du TPM.
        unsafe {
            Self {
                prime: load((*data).prime),
                a: load((*data).a),
            }
        }
    }

    fn mul(&self, a: &BigUint, b: &BigUint) -> BigUint {
        a * b % &self.prime
    }

    /// Les deux nombres sont plus petits que `prime`.
    fn sub(&self, a: &BigUint, b: &BigUint) -> BigUint {
        (a + &self.prime - b) % &self.prime
    }

    /// # Safety
    ///
    /// `point` doit être un point valide du TPM.
    unsafe fn load_point(&self, point: *const Point) -> Jacobian {
        // SAFETY: ses coordonnées sont des nombres valides.
        let (x, y) = unsafe { (load((*point).x), load((*point).y)) };
        Jacobian {
            x: x % &self.prime,
            y: y % &self.prime,
            z: 1u32.into(),
        }
    }

    /// Renvoie faux si le résultat est à l'infini.
    ///
    /// # Safety
    ///
    /// `result` doit être un point valide du TPM.
    unsafe fn store_point(&self, result: *mut Point, point: &Jacobian) -> i32 {
        let inverse = point.z.modinv(&self.prime);
        // SAFETY: ses coordonnées sont des nombres valides.
        unsafe {
            let result = &*result;
            let Some(inverse) = inverse.filter(|_| !point.is_infinity()) else {
                store(result.z, &BigUint::ZERO);
                return 0;
            };
            let square = self.mul(&inverse, &inverse);
            store(result.x, &self.mul(&point.x, &square))
                & store(result.y, &self.mul(&point.y, &self.mul(&square, &inverse)))
                & store(result.z, &1u32.into())
        }
    }

    fn double(&self, p: &Jacobian) -> Jacobian {
        if p.is_infinity() || p.y == BigUint::ZERO {
            return Jacobian::infinity();
        }
        let yy = self.mul(&p.y, &p.y);
        let zz = self.mul(&p.z, &p.z);
        let s = self.mul(&p.x, &yy) * 4u32 % &self.prime;
        let slope = self.mul(&p.x, &p.x) * 3u32 + &self.a * self.mul(&zz, &zz);
        let slope = slope % &self.prime;
        let x = self.sub(&self.mul(&slope, &slope), &(&s * 2u32 % &self.prime));
        let y = self.mul(&slope, &self.sub(&s, &x));
        Jacobian {
            y: self.sub(&y, &(self.mul(&yy, &yy) * 8u32 % &self.prime)),
            z: self.mul(&p.y, &p.z) * 2u32 % &self.prime,
            x,
        }
    }

    fn add(&self, p: &Jacobian, q: &Jacobian) -> Jacobian {
        if p.is_infinity() {
            return q.clone();
        }
        if q.is_infinity() {
            return p.clone();
        }
        let (pzz, qzz) = (self.mul(&p.z, &p.z), self.mul(&q.z, &q.z));
        let u1 = self.mul(&p.x, &qzz);
        let s1 = self.mul(&p.y, &self.mul(&qzz, &q.z));
        let h = self.sub(&self.mul(&q.x, &pzz), &u1);
        let r = self.sub(&self.mul(&q.y, &self.mul(&pzz, &p.z)), &s1);
        if h == BigUint::ZERO {
            return if r == BigUint::ZERO {
                self.double(p)
            } else {
                Jacobian::infinity()
            };
        }
        let hh = self.mul(&h, &h);
        let hhh = self.mul(&hh, &h);
        let v = self.mul(&u1, &hh);
        let x = self.sub(&self.mul(&r, &r), &hhh);
        let x = self.sub(&x, &(&v * 2u32 % &self.prime));
        let y = self.mul(&r, &self.sub(&v, &x));
        Jacobian {
            y: self.sub(&y, &self.mul(&s1, &hhh)),
            z: self.mul(&h, &self.mul(&p.z, &q.z)),
            x,
        }
    }

    fn times(&self, point: &Jacobian, scalar: &BigUint) -> Jacobian {
        let mut result = Jacobian::infinity();
        for bit in (0..scalar.bits()).rev() {
            result = self.double(&result);
            if scalar.bit(bit) {
                result = self.add(&result, point);
            }
        }
        result
    }
}

/// Multiplie un point, celui de base de la courbe s'il est nul.
#[unsafe(no_mangle)]
unsafe extern "C" fn BnEccModMult(
    result: *mut Point,
    point: *const Point,
    scalar: *const Number,
    data: *const CurveRef,
) -> i32 {
    // SAFETY: le TPM ne donne que des nombres, points et courbes valides.
    unsafe {
        let curve = Curve::load((*data).0);
        let point = point_or_base(point, (*data).0);
        let product = curve.times(&curve.load_point(point), &load(scalar));
        curve.store_point(result, &product)
    }
}

/// Somme de deux produits.
#[unsafe(no_mangle)]
unsafe extern "C" fn BnEccModMult2(
    result: *mut Point,
    first: *const Point,
    first_scalar: *const Number,
    second: *const Point,
    second_scalar: *const Number,
    data: *const CurveRef,
) -> i32 {
    // SAFETY: idem.
    unsafe {
        let curve = Curve::load((*data).0);
        let first = curve.load_point(point_or_base(first, (*data).0));
        let second = curve.load_point(second);
        let sum = curve.add(
            &curve.times(&first, &load(first_scalar)),
            &curve.times(&second, &load(second_scalar)),
        );
        curve.store_point(result, &sum)
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn BnEccAdd(
    result: *mut Point,
    first: *const Point,
    second: *const Point,
    data: *const CurveRef,
) -> i32 {
    // SAFETY: idem.
    unsafe {
        let curve = Curve::load((*data).0);
        let sum = curve.add(&curve.load_point(first), &curve.load_point(second));
        curve.store_point(result, &sum)
    }
}

/// # Safety
///
/// `data` doit décrire une courbe du TPM.
unsafe fn point_or_base(point: *const Point, data: *const CurveData) -> *const Point {
    if point.is_null() {
        // SAFETY: seule l'adresse est calculée.
        unsafe { &raw const (*data).base }
    } else {
        point
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(hex: &str) -> BigUint {
        BigUint::parse_bytes(hex.as_bytes(), 16).unwrap()
    }

    /// Points connus de P-256 (NIST), dont l'ordre de la courbe.
    #[test]
    fn points_of_p256_are_right() {
        let prime = number("FFFFFFFF00000001000000000000000000000000FFFFFFFFFFFFFFFFFFFFFFFF");
        let order = number("FFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551");
        let curve = Curve {
            a: &prime - 3u32,
            prime,
        };
        let base = Jacobian {
            x: number("6B17D1F2E12C4247F8BCE6E563A440F277037D812DEB33A0F4A13945D898C296"),
            y: number("4FE342E2FE1A7F9B8EE7EB4A7C0F9E162BCE33576B315ECECBB6406837BF51F5"),
            z: 1u32.into(),
        };
        let x = |point: &Jacobian| {
            let inverse = point.z.modinv(&curve.prime).unwrap();
            curve.mul(&point.x, &curve.mul(&inverse, &inverse))
        };
        let double = curve.times(&base, &2u32.into());
        assert_eq!(
            x(&double),
            number("7CF27B188D034F7E8A52380304B51AC3C08969E277F21B35A60B48FC47669978")
        );
        let triple = curve.add(&double, &base);
        assert_eq!(
            x(&triple),
            number("5ECBE4D1A6330A44C8F7EF951D4BF165E6C6B721EFADA985FB41661BC6E7FD6C")
        );
        assert_eq!(x(&curve.times(&base, &(&order - 1u32))), base.x);
        assert!(curve.times(&base, &order).is_infinity());
        // Additionner un point à lui-même ou à son opposé.
        assert_eq!(x(&curve.add(&base, &base)), x(&double));
        let opposite = curve.times(&base, &(&order - 1u32));
        assert!(curve.add(&base, &opposite).is_infinity());
    }
}
