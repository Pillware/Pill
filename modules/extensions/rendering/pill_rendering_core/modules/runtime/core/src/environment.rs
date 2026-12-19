//! The light a panorama gives the surfaces under it, as small maps a lit shader reads.
//! # Responsibilities: average it for matte surfaces, blur it by roughness for glossy ones

// Standard library
use std::f32::consts::PI;

// External crates
use glam::{Mat3, Vec2, Vec3};
use pill_rendering::assets::{
    equirect_direction, equirect_footprint_at, equirect_uv, expected_byte_count,
};
use pill_rendering::Texture;

/// The brightest a panorama texel counts as. A sun is thousands of times brighter, and the
/// scene's directional light already stands for it.
const MAX_RADIANCE: f32 = 100.0;

/// The panorama is shrunk to at most this before anything reads it.
const MAX_SOURCE_SIZE: (u32, u32) = SPECULAR_SIZE;

const DIFFUSE_SIZE: (u32, u32) = (32, 16);

/// The grid of directions each diffuse texel sums.
const DIFFUSE_SAMPLE_GRID: (u32, u32) = (64, 32);

/// The size of the sharpest specular level; each next one is half as wide.
const SPECULAR_SIZE: (u32, u32) = (512, 256);

/// Specular levels, from roughness 0 to roughness 1 in even steps. `pbr_surface.hlsl` picks
/// the level as `roughness * 5`.
const SPECULAR_LEVEL_COUNT: u32 = 6;

/// Samples per texel of specular level 1. Each next level blurs wider and takes twice as many.
const SPECULAR_SAMPLE_COUNT: u32 = 64;

/// The light of one panorama before its exposure and tint: gathered around each normal, and
/// around each mirrored direction at every roughness step.
pub struct EnvironmentMaps {
    pub diffuse: RadianceMap,
    pub specular: Vec<RadianceMap>,
}

impl EnvironmentMaps {
    /// The maps of `panorama`, or `None` when its texels are missing.
    pub fn from_panorama(panorama: &Texture) -> Option<Self> {
        let size = (panorama.width, panorama.height);
        let byte_count = expected_byte_count(panorama.texture_type, size.0, size.1);
        if byte_count == 0 || panorama.rgba.len() < byte_count {
            return None;
        }
        let source_size = (size.0.min(MAX_SOURCE_SIZE.0), size.1.min(MAX_SOURCE_SIZE.1));
        let shrunk = ShrunkCopies::of(RadianceMap::shrunk(size, source_size, |column, row| {
            Vec3::from(panorama.radiance_at(column, row)).min(Vec3::splat(MAX_RADIANCE))
        }));
        Some(Self {
            diffuse: diffuse_map(&shrunk.resampled(DIFFUSE_SAMPLE_GRID)),
            specular: (0..SPECULAR_LEVEL_COUNT)
                .map(|level| {
                    let size = (SPECULAR_SIZE.0 >> level, SPECULAR_SIZE.1 >> level);
                    if level == 0 {
                        return shrunk.resampled(size);
                    }
                    let roughness = level as f32 / (SPECULAR_LEVEL_COUNT - 1) as f32;
                    let sample_count = SPECULAR_SAMPLE_COUNT << (level - 1);
                    let samples = lobe_samples(roughness, sample_count, &shrunk);
                    specular_map(&shrunk, size, &samples)
                })
                .collect(),
        })
    }
}

/// The cosine-weighted average of `samples` around each direction.
fn diffuse_map(samples: &RadianceMap) -> RadianceMap {
    let samples: Vec<(Vec3, Vec3, f32)> = samples
        .directions()
        .zip(&samples.texels)
        // A row's texels cover less of the sphere the nearer it is to a pole.
        .map(|(direction, radiance)| {
            let share = Vec2::new(direction.x, direction.z).length();
            (direction, *radiance, share)
        })
        .collect();
    RadianceMap::from_directions(DIFFUSE_SIZE, |normal| {
        let mut sum = Vec3::ZERO;
        let mut weight_sum = 0.0;
        for (direction, radiance, share) in &samples {
            let weight = normal.dot(*direction).max(0.0) * share;
            sum += *radiance * weight;
            weight_sum += weight;
        }
        sum / weight_sum
    })
}

/// The weighted average of the lobe's samples around each direction, seen head on.
fn specular_map(shrunk: &ShrunkCopies, size: (u32, u32), samples: &[LobeSample]) -> RadianceMap {
    let (width, height) = size;
    let weight_sum: f32 = samples.iter().map(|sample| sample.weight).sum();
    let mut texels = Vec::with_capacity(width as usize * height as usize);
    for row in 0..height {
        // The lobe of a row's first texel; the others are it, turned around the vertical axis.
        let normal = texel_direction((0, row), size);
        let tangent = Vec3::Y.cross(normal).normalize();
        let to_world = Mat3::from_cols(tangent, normal.cross(tangent), normal);
        let lobe: Vec<((f32, f32), &RadianceMap, f32)> = samples
            .iter()
            .map(|sample| {
                let place = equirect_uv(to_world * sample.direction);
                (place, shrunk.copy_at(sample.level), sample.weight)
            })
            .collect();
        for column in 0..width {
            let turn = column as f32 / width as f32;
            let sum: Vec3 = lobe
                .iter()
                .map(|((u, v), copy, weight)| copy.sample_at((u + turn, *v)) * *weight)
                .sum();
            texels.push(sum / weight_sum);
        }
    }
    RadianceMap {
        width,
        height,
        texels,
    }
}

/// One light direction around +Z, its weight, and the shrunk copy it reads.
struct LobeSample {
    direction: Vec3,
    weight: f32,
    level: f32,
}

/// The directions a GGX surface of `roughness` facing +Z reflects a viewer at +Z into.
fn lobe_samples(roughness: f32, sample_count: u32, shrunk: &ShrunkCopies) -> Vec<LobeSample> {
    let alpha_squared = roughness.powi(4);
    let texel_solid_angle = shrunk.texel_solid_angle();
    (0..sample_count)
        .filter_map(|index| {
            // Step 1: A half vector from the GGX distribution, on a Hammersley point.
            let azimuth = 2.0 * PI * index as f32 / sample_count as f32;
            let fraction = (index.reverse_bits() as f64 / 2f64.powi(32)) as f32;
            let cosine_squared = (1.0 - fraction) / (1.0 + (alpha_squared - 1.0) * fraction);
            let cosine = cosine_squared.sqrt();
            let sine = (1.0 - cosine_squared).max(0.0).sqrt();
            let half_vector = Vec3::new(sine * azimuth.cos(), sine * azimuth.sin(), cosine);

            // Step 2: The viewer mirrored about it; below the surface reflects nothing.
            let direction = half_vector * (2.0 * cosine) - Vec3::Z;
            if direction.z <= 0.0 {
                return None;
            }

            // Step 3: The share of the sphere this sample stands for, as a shrunk copy.
            let spread = cosine_squared * (alpha_squared - 1.0) + 1.0;
            let probability = alpha_squared / (PI * spread * spread) / 4.0;
            let solid_angle = 1.0 / (sample_count as f32 * probability);
            Some(LobeSample {
                direction,
                weight: direction.z,
                level: 0.5 * (solid_angle / texel_solid_angle).log2(),
            })
        })
        .collect()
}

/// A panorama of linear radiance, laid out as `equirect_uv` reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct RadianceMap {
    pub width: u32,
    pub height: u32,
    pub texels: Vec<Vec3>,
}

impl RadianceMap {
    /// The map whose every texel holds `radiance` of the direction through its centre.
    fn from_directions(size: (u32, u32), radiance: impl Fn(Vec3) -> Vec3) -> Self {
        Self {
            width: size.0,
            height: size.1,
            texels: directions(size).map(radiance).collect(),
        }
    }

    /// A `size` image of `texel` shrunk to `new_size`, each new texel the average of its block.
    fn shrunk(size: (u32, u32), new_size: (u32, u32), texel: impl Fn(u32, u32) -> Vec3) -> Self {
        let block = |index: u32, size: u32, new_size: u32| {
            index * size / new_size..(index + 1) * size / new_size
        };
        let mut texels = Vec::with_capacity(new_size.0 as usize * new_size.1 as usize);
        for new_row in 0..new_size.1 {
            let rows = block(new_row, size.1, new_size.1);
            for new_column in 0..new_size.0 {
                let columns = block(new_column, size.0, new_size.0);
                let count = (rows.len() * columns.len()) as f32;
                let sum: Vec3 = rows
                    .clone()
                    .flat_map(|row| columns.clone().map(move |column| (column, row)))
                    .map(|(column, row)| texel(column, row))
                    .sum();
                texels.push(sum / count);
            }
        }
        Self {
            width: new_size.0,
            height: new_size.1,
            texels,
        }
    }

    fn texel(&self, column: u32, row: u32) -> Vec3 {
        self.texels[(row * self.width + column) as usize]
    }

    /// The radiance along `direction`, blended between the four nearest texels.
    fn sample(&self, direction: Vec3) -> Vec3 {
        self.sample_at(equirect_uv(direction))
    }

    fn sample_at(&self, place: (f32, f32)) -> Vec3 {
        let footprint = equirect_footprint_at(place, self.width, self.height);
        let [left, right] = footprint.columns;
        let [across, down] = footprint.fractions;
        let [top, bottom] = footprint
            .rows
            .map(|row| self.texel(left, row).lerp(self.texel(right, row), across));
        top.lerp(bottom, down)
    }

    fn directions(&self) -> impl Iterator<Item = Vec3> {
        directions((self.width, self.height))
    }
}

/// The direction through the centre of each texel of a `size` panorama, row by row.
fn directions(size: (u32, u32)) -> impl Iterator<Item = Vec3> {
    (0..size.1)
        .flat_map(move |row| (0..size.0).map(move |column| texel_direction((column, row), size)))
}

fn texel_direction((column, row): (u32, u32), (width, height): (u32, u32)) -> Vec3 {
    equirect_direction(
        (column as f32 + 0.5) / width as f32,
        (row as f32 + 0.5) / height as f32,
    )
}

/// A panorama and its copies, each half the size of the one before.
struct ShrunkCopies {
    levels: Vec<RadianceMap>,
}

impl ShrunkCopies {
    fn of(panorama: RadianceMap) -> Self {
        let mut levels = vec![panorama];
        while let Some(last) = levels
            .last()
            .filter(|last| last.width > 1 && last.height > 1)
        {
            let (size, half) = ((last.width, last.height), (last.width / 2, last.height / 2));
            let next = RadianceMap::shrunk(size, half, |column, row| last.texel(column, row));
            levels.push(next);
        }
        Self { levels }
    }

    /// The copy nearest to `level`.
    fn copy_at(&self, level: f32) -> &RadianceMap {
        let last = self.levels.len() - 1;
        &self.levels[(level.round().max(0.0) as usize).min(last)]
    }

    /// The panorama at another size, read from the copy whose texels are as wide.
    fn resampled(&self, size: (u32, u32)) -> RadianceMap {
        let copy = self.copy_at((self.levels[0].width as f32 / size.0 as f32).log2());
        if (copy.width, copy.height) == size {
            return copy.clone();
        }
        RadianceMap::from_directions(size, |direction| copy.sample(direction))
    }

    /// The part of the sphere one texel of the largest copy covers at the horizon.
    fn texel_solid_angle(&self) -> f32 {
        let largest = &self.levels[0];
        2.0 * PI * PI / (largest.width * largest.height) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pill_rendering::TextureType;

    /// The maps of a 64×32 panorama holding `radiance` of each direction in all three channels.
    fn maps_of(radiance: impl Fn(Vec3) -> f32) -> EnvironmentMaps {
        let (width, height) = (64, 32);
        let rgba: Vec<f32> = directions((width, height))
            .flat_map(|direction| {
                let value = radiance(direction);
                [value, value, value, 1.0]
            })
            .collect();
        let panorama =
            Texture::from_rgba_f32("sky", TextureType::Equirect, &rgba, width, height).unwrap();
        EnvironmentMaps::from_panorama(&panorama).expect("a whole panorama has maps")
    }

    fn assert_uniform(map: &RadianceMap, expected: f32) {
        for texel in &map.texels {
            assert!(
                (*texel - Vec3::splat(expected)).abs().max_element() < expected * 1.0e-3,
                "{texel} in the {}x{} map, expected {expected}",
                map.width,
                map.height
            );
        }
    }

    #[test]
    fn uniform_sky_of_2_every_map_is_2() {
        let maps = maps_of(|_| 2.0);
        assert_uniform(&maps.diffuse, 2.0);
        assert_eq!(maps.specular.len(), SPECULAR_LEVEL_COUNT as usize);
        for level in &maps.specular {
            assert_uniform(level, 2.0);
        }
    }

    #[test]
    fn texel_above_the_cap_counts_as_the_cap() {
        let maps = maps_of(|_| 5000.0);
        assert_uniform(&maps.diffuse, MAX_RADIANCE);
        assert_uniform(&maps.specular[0], MAX_RADIANCE);
    }

    #[test]
    fn half_bright_sky_lights_the_side_that_faces_it() {
        for bright in [Vec3::Y, Vec3::X, Vec3::NEG_Z] {
            let maps = maps_of(|direction| {
                if direction.dot(bright) > 0.0 {
                    1.0
                } else {
                    0.0
                }
            });
            for map in std::iter::once(&maps.diffuse).chain(&maps.specular) {
                let (facing, away) = (map.sample(bright).x, map.sample(-bright).x);
                assert!(facing > 0.95, "{bright}: {facing} at width {}", map.width);
                assert!(away < 0.05, "{bright}: {away} at width {}", map.width);
            }
            let edge = maps.diffuse.sample(bright.any_orthonormal_vector()).x;
            assert!((edge - 0.5).abs() < 0.05, "{bright}: {edge} at the edge");
        }
    }

    #[test]
    fn rougher_level_spreads_a_small_lamp_wider() {
        let maps = maps_of(|direction| {
            if direction.dot(Vec3::X) > 0.95 {
                10.0
            } else {
                0.0
            }
        });
        let towards_lamp: Vec<f32> = maps
            .specular
            .iter()
            .map(|level| level.sample(Vec3::X).x)
            .collect();
        assert!(
            towards_lamp.is_sorted_by(|sharper, rougher| sharper >= rougher),
            "{towards_lamp:?}"
        );
        let beside_lamp = Vec3::new(1.0, 1.0, 0.0).normalize();
        assert_eq!(maps.specular[0].sample(beside_lamp).x, 0.0);
        assert!(maps.specular[5].sample(beside_lamp).x > 0.1);
    }

    #[test]
    fn panorama_without_its_texels_has_no_maps() {
        let mut panorama =
            Texture::from_rgba_f32("sky", TextureType::Equirect, &[1.0; 8], 2, 1).unwrap();
        panorama.rgba = Vec::new().into();
        assert!(EnvironmentMaps::from_panorama(&panorama).is_none());
    }
}
