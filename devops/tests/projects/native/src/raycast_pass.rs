//! # Responsibilities
//! - Draws the balls on the CPU: one ray per pixel, no shader and no draw call.

// External crates
use pill_core::math::Vector3f;
use pill_renderer_api::components::RenderViewport;
use pill_renderer_api::error::Result;
use pill_renderer_api::pass::{FrameContext, InitContext, Pass, PassIo, QueryHandle, Target};
use pill_rendering_core::camera::CameraParameters;
use pill_rendering_core::picking::{ray_through_screen_point, Ray};

// Current crate
use crate::nearest_balls::{Ball, NearestBalls};

/// The size of the picture. The renderer stretches it over the target.
const SIZE: (u32, u32) = (160, 90);

/// Each ray is tested against this many of the nearest balls.
const MOST_BALLS: usize = 16;

/// Where the light comes from.
const LIGHT: Vector3f = Vector3f::new(0.5, 0.7, 0.5);

pub struct RaycastInputs {
    pub balls: QueryHandle<NearestBalls>,
}

pub struct RaycastOutputs {
    pub picture: Target,
}

/// Ray casts the balls from the surface's own camera.
pub struct RaycastPass {
    pub inputs: RaycastInputs,
    pub outputs: RaycastOutputs,
}

impl Pass for RaycastPass {
    type Gpu = ();

    fn io(&self, io: &mut PassIo) {
        io.query(self.inputs.balls);
        io.write(self.outputs.picture);
    }

    fn init(&self, _ctx: &mut InitContext<'_>) -> Result<()> {
        Ok(())
    }

    fn draw(&mut self, _gpu: &mut (), frame: &mut FrameContext<'_>) -> Result<()> {
        let balls = frame.query(self.inputs.balls)?.balls();
        let balls = &balls[..balls.len().min(MOST_BALLS)];
        let view = frame.view();
        let aspect = view.viewport.width as f32 / view.viewport.height.max(1) as f32;
        let mut camera = CameraParameters::new();
        camera.update_from_components(&view.camera, &view.transform, aspect);

        let screen = RenderViewport::full(SIZE.0, SIZE.1);
        let mut pixels = Vec::with_capacity((SIZE.0 * SIZE.1 * 4) as usize);
        for y in 0..SIZE.1 {
            for x in 0..SIZE.0 {
                let point = (x as f32 + 0.5, y as f32 + 0.5);
                let ray = ray_through_screen_point(&camera, point, screen);
                pixels.extend(ray.map_or([0, 0, 0, 255], |ray| trace(&ray, balls)));
            }
        }
        frame.write_pixels(self.outputs.picture, SIZE, &pixels)
    }
}

/// What a ray sees: the side of the nearest ball it hits, lit, or the background.
fn trace(ray: &Ray, balls: &[Ball]) -> [u8; 4] {
    let hits = balls
        .iter()
        .filter_map(|ball| Some((distance_to(ray, ball)?, ball)));
    let Some((distance, ball)) = hits.min_by(|a, b| a.0.total_cmp(&b.0)) else {
        return [20, 24, 32, 255];
    };
    let normal = (ray.origin + ray.direction * distance - ball.center) / ball.radius;
    let light = normal.dot(LIGHT.normalize()).max(0.0) * 0.85 + 0.15;
    let [red, green, blue] = [1.0, 0.45, 0.35].map(|colour| (colour * light * 255.0) as u8);
    [red, green, blue, 255]
}

/// How far along the ray the ball is hit, if it is.
fn distance_to(ray: &Ray, ball: &Ball) -> Option<f32> {
    let to_center = ball.center - ray.origin;
    let along = to_center.dot(ray.direction);
    let half_chord = ball.radius * ball.radius - (to_center.length_squared() - along * along);
    let distance = along - half_chord.max(0.0).sqrt();
    (half_chord >= 0.0 && distance > 0.0).then_some(distance)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ray_sees_the_nearest_ball_in_its_way() {
        let ball = |z: f32, radius: f32| Ball {
            center: Vector3f::new(0.0, 0.0, z),
            radius,
        };
        let ray = |x: f32| Ray {
            origin: Vector3f::new(x, 0.0, 0.0),
            direction: Vector3f::NEG_Z,
        };
        let balls = [ball(-9.0, 2.0), ball(-4.0, 1.0)];

        assert_eq!(distance_to(&ray(0.0), &balls[1]), Some(3.0));
        assert_eq!(distance_to(&ray(0.0), &ball(4.0, 1.0)), None);
        assert_eq!(trace(&ray(0.0), &balls), trace(&ray(0.0), &balls[1..]));
        assert_ne!(trace(&ray(1.5), &balls), trace(&ray(5.0), &balls));
    }
}
