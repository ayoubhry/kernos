//! Mise à l'échelle de l'image, centrée dans la fenêtre sans la déformer.

#[derive(Debug, PartialEq, Eq)]
pub struct Viewport {
    source: (u32, u32),
    window: (u32, u32),
    /// Coin supérieur gauche et taille de l'image dans la fenêtre.
    origin: (u32, u32),
    size: (u32, u32),
}

/// Pixels source à mélanger, et part du second sur 256.
#[derive(Clone, Copy)]
struct Blend {
    first: usize,
    second: usize,
    weight: u32,
}

impl Viewport {
    pub fn fit(source: (u32, u32), window: (u32, u32)) -> Self {
        let product = |a: u32, b: u32| u64::from(a) * u64::from(b);
        let size = if product(window.0, source.1) <= product(window.1, source.0) {
            let height = product(window.0, source.1) / u64::from(source.0);
            (window.0, height as u32)
        } else {
            let width = product(window.1, source.0) / u64::from(source.1);
            (width as u32, window.1)
        };
        Self {
            source,
            window,
            origin: ((window.0 - size.0) / 2, (window.1 - size.1) / 2),
            size,
        }
    }

    /// Position dans l'image, de 0 à 1 ; hors de l'image, le bord le plus proche.
    pub fn locate(&self, x: f64, y: f64) -> (f64, f64) {
        let ratio = |position: f64, origin: u32, size: u32| {
            let last = f64::from(size.max(2) - 1);
            ((position - f64::from(origin)) / last).clamp(0.0, 1.0)
        };
        (
            ratio(x, self.origin.0, self.size.0),
            ratio(y, self.origin.1, self.size.1),
        )
    }

    /// Dessine `image` (4 octets par pixel) dans `target`, un `0x00RRGGBB` par
    /// pixel de la fenêtre. Rien n'est dessiné tant que l'image est vide.
    pub fn draw(&self, image: &[u8], target: &mut [u32]) {
        target.fill(0);
        let width = self.source.0 as usize;
        let (pixels, _) = image.as_chunks::<4>();
        if pixels.len() < width * self.source.1 as usize {
            return;
        }
        let columns = blends(self.source.0, self.size.0);
        let rows = blends(self.source.1, self.size.1);
        let lines = target
            .chunks_exact_mut(self.window.0.max(1) as usize)
            .skip(self.origin.1 as usize);
        for (line, row) in lines.zip(rows) {
            let line = &mut line[self.origin.0 as usize..][..self.size.0 as usize];
            let top = &pixels[row.first * width..][..width];
            if self.size == self.source {
                for (out, pixel) in line.iter_mut().zip(top) {
                    *out = u32::from_le_bytes(*pixel) & 0x00FF_FFFF;
                }
                continue;
            }
            let bottom = &pixels[row.second * width..][..width];
            for (out, column) in line.iter_mut().zip(&columns) {
                let across = |line: &[[u8; 4]]| {
                    let (a, b) = (line[column.first], line[column.second]);
                    mix(u32::from_le_bytes(a), u32::from_le_bytes(b), column.weight)
                };
                *out = mix(across(top), across(bottom), row.weight);
            }
        }
    }
}

/// Correspondance de chaque pixel d'arrivée, par interpolation linéaire.
fn blends(source: u32, target: u32) -> Vec<Blend> {
    let ratio = f64::from(source) / f64::from(target.max(1));
    let last = source as usize - 1;
    (0..target)
        .map(|i| {
            let position = ((f64::from(i) + 0.5) * ratio - 0.5).max(0.0);
            let first = (position as usize).min(last);
            Blend {
                first,
                second: (first + 1).min(last),
                weight: (position.fract() * 256.0) as u32,
            }
        })
        .collect()
}

/// Mélange deux couleurs, deux composantes à la fois.
fn mix(a: u32, b: u32, weight: u32) -> u32 {
    const RED_BLUE: u32 = 0x00FF_00FF;
    const GREEN: u32 = 0x0000_FF00;
    let part = |mask: u32| ((a & mask) * (256 - weight) + (b & mask) * weight) >> 8 & mask;
    part(RED_BLUE) | part(GREEN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_is_centered_without_distortion() {
        let wide = Viewport::fit((640, 480), (1920, 960));
        assert_eq!((wide.origin, wide.size), ((320, 0), (1280, 960)));
        let tall = Viewport::fit((640, 480), (320, 1000));
        assert_eq!((tall.origin, tall.size), ((0, 380), (320, 240)));
        assert_eq!(wide.locate(320.0, 0.0), (0.0, 0.0));
        assert_eq!(wide.locate(1599.0, 959.0), (1.0, 1.0));
        assert_eq!(wide.locate(-50.0, 5000.0), (0.0, 1.0));
    }

    #[test]
    fn drawing_scales_and_leaves_black_bars() {
        let image: Vec<u8> = [0xFF11_2233u32, 0x0044_5566]
            .iter()
            .flat_map(|p| p.to_le_bytes())
            .collect();
        let mut target = [1; 8];
        Viewport::fit((2, 1), (2, 1)).draw(&image, &mut target[..2]);
        assert_eq!(target[..2], [0x0011_2233, 0x0044_5566]);

        Viewport::fit((2, 1), (4, 2)).draw(&image, &mut target);
        assert_eq!((target[0], target[3]), (0x0011_2233, 0x0044_5566));
        assert!(target[1] > target[0] && target[1] < target[2]);

        Viewport::fit((2, 1), (2, 4)).draw(&image, &mut target);
        assert_eq!(target[..2], [0, 0]);
        assert_eq!(target[2..4], [0x0011_2233, 0x0044_5566]);
        // Une fenêtre réduite ou une image pas encore lue ne plantent pas.
        Viewport::fit((2, 1), (0, 0)).draw(&image, &mut []);
        Viewport::fit((2, 1), (2, 4)).draw(&[], &mut target);
    }
}
