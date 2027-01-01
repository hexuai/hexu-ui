//! How a bee gets around. A spring pulls it to where it wants to be, so it speeds up, leans into its
//! way, overshoots a little and settles on its feet.

use egui::{Pos2, Vec2, vec2};

/// How hard the spring pulls, and how much it swings past its goal.
const PULL: f32 = 6.2;
const DAMPING: f32 = 0.80;
/// The longest step of the spring, in seconds.
const STEP: f32 = 1.0 / 90.0;
/// A bee is there when it is this close, in points, and about as slow.
const CLOSE: f32 = 3.0;

/// Where a bee wants to be.
#[derive(Clone, Copy, Debug)]
pub struct Goal {
    pub at: Pos2,
    /// How steep the ground under it is, or nothing to hover.
    pub ground: Option<f32>,
    /// The side it looks to once it is there.
    pub looks_left: bool,
    /// The fastest it goes, in points per second.
    pub pace: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Flight {
    pub at: Pos2,
    pub speed: Vec2,
    /// From -1 to 1, see [`super::bee::Pose`].
    pub facing: f32,
    pub pitch: f32,
    /// From 0, in the air, to 1, on its feet.
    pub stands: f32,
    /// How far its wings are in their beat, in radians.
    pub beat: f32,
}

impl Flight {
    pub fn starting(at: Pos2, looks_left: bool) -> Self {
        Self { at, speed: Vec2::ZERO, facing: if looks_left { -1.0 } else { 1.0 }, pitch: 0.0, stands: 0.0, beat: 0.0 }
    }

    /// A bee that stands still where it wants to be.
    pub fn at_rest(goal: &Goal) -> Self {
        let mut bee = Self::starting(goal.at, goal.looks_left);
        if let Some(slope) = goal.ground {
            (bee.stands, bee.pitch) = (1.0, slope * bee.facing);
        }
        bee
    }

    pub fn is_there(&self, goal: &Goal) -> bool {
        self.at.distance(goal.at) < CLOSE && self.speed.length() < CLOSE * 8.0
    }

    /// Moves on by `dt` seconds. `beat` is the speed of its wings.
    pub fn fly(&mut self, goal: &Goal, dt: f32, beat: f32) {
        let mut left = dt.clamp(0.0, 0.1);
        while left > 0.0 {
            let dt = left.min(STEP);
            left -= dt;
            let way = goal.at - self.at;
            let far = way.length();
            // A long way goes up first and comes down on the goal.
            let aim = way - vec2(0.0, (far * 0.45).min(130.0) * (far / 60.0).min(1.0));
            // Far away the spring would pull too hard. This much holds the pace.
            let aim = aim * (goal.pace * 2.0 * DAMPING / PULL / aim.length().max(1.0)).min(1.0);
            self.speed += (aim * PULL * PULL - self.speed * 2.0 * DAMPING * PULL) * dt;
            self.speed = self.speed.normalized() * self.speed.length().min(goal.pace);
            self.at += self.speed * dt;

            let is_there = self.is_there(goal);
            let lands = goal.ground.filter(|_| far < 14.0);
            let side = if self.speed.x.abs() > 16.0 && !is_there {
                self.speed.x.signum()
            } else if far < 24.0 {
                if goal.looks_left { -1.0 } else { 1.0 }
            } else {
                self.facing.signum()
            };
            let near = |rate: f32| 1.0 - (-rate * dt).exp();
            self.facing += (side - self.facing) * near(13.0);
            let lean = match lands {
                Some(slope) => slope * side,
                // It follows its way, and leans forward the faster it is.
                None => {
                    let share = (self.speed.length() / 160.0).min(1.0);
                    (self.speed.y.atan2(self.speed.x.abs().max(30.0)) * 0.70 + 0.13) * share
                }
            };
            self.pitch += (lean.clamp(-0.75, 0.75) - self.pitch) * near(9.0);
            self.stands += (f32::from(u8::from(lands.is_some())) - self.stands) * near(14.0);
        }
        self.beat = (self.beat + beat * dt) % (std::f32::consts::TAU * 64.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    fn goal(at: Pos2, ground: Option<f32>) -> Goal {
        Goal { at, ground, looks_left: false, pace: 420.0 }
    }

    #[test]
    fn a_bee_takes_a_curve_lands_on_its_feet_and_looks_the_way_it_should() {
        for dt in [1.0 / 144.0, 1.0 / 60.0, 1.0 / 20.0] {
            let goal = goal(pos2(-300.0, 0.0), Some(-0.5));
            let mut bee = Flight::starting(Pos2::ZERO, false);
            let (mut highest, mut looked_left, mut time) = (0.0_f32, false, 0.0);
            while !(bee.is_there(&goal) && bee.stands > 0.97) {
                bee.fly(&goal, dt, 40.0);
                highest = highest.min(bee.at.y);
                looked_left |= bee.facing < -0.9;
                time += dt;
                assert!(time < 4.0, "{bee:?}");
            }
            assert!(highest < -20.0 && looked_left, "{highest}");
            for _ in 0..60 {
                bee.fly(&goal, 1.0 / 60.0, 40.0);
            }
            assert!(bee.facing > 0.9 && (bee.pitch + 0.5).abs() < 0.05, "{bee:?}");
        }
    }

    #[test]
    fn a_bee_leans_along_its_way_and_never_passes_its_pace() {
        let mut bee = Flight::starting(Pos2::ZERO, false);
        let (mut up, mut down) = (false, false);
        let goal = goal(pos2(320.0, 0.0), None);
        for _ in 0..240 {
            bee.fly(&goal, 1.0 / 60.0, 40.0);
            assert!(bee.speed.length() <= 420.1 && bee.at.is_finite(), "{bee:?}");
            assert!(bee.pitch.abs() <= 0.76);
            up |= bee.pitch < -0.05;
            down |= bee.pitch > 0.1;
        }
        assert!(up && down);
    }

    #[test]
    fn a_long_frame_does_not_throw_a_bee_off_the_page() {
        let goal = goal(pos2(50.0, 20.0), None);
        let mut bee = Flight::starting(Pos2::ZERO, false);
        for _ in 0..100 {
            bee.fly(&goal, 5.0, 40.0);
        }
        assert!(bee.is_there(&goal), "{bee:?}");
        let still = Flight::at_rest(&goal);
        assert!(still.is_there(&goal) && still.stands == 0.0);
    }
}
