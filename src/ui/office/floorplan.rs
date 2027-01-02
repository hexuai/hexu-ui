//! Coordinates in the studio plates, independent of camera zoom and screen size.
//! Every station has a short spur onto the east-west corridor at y = 540.
use egui::{Pos2, Vec2, pos2, vec2};

pub(super) const SIZE: Vec2 = vec2(1672., 941.);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Room {
    Engineering,
    Conference,
    Review,
    Lounge,
}

impl Room {
    pub fn capacity(self) -> usize {
        match self {
            Self::Engineering | Self::Conference => 6,
            Self::Review => 4,
            Self::Lounge => 5,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Engineering => "Engineering",
            Self::Conference => "War room",
            Self::Review => "Review counter",
            Self::Lounge => "Lounge",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Seat {
    pub room: Room,
    pub index: usize,
}

impl Seat {
    pub fn floor(self) -> usize {
        self.index / self.room.capacity()
    }

    pub fn at(self) -> Pos2 {
        let i = self.index % self.room.capacity();
        match self.room {
            Room::Engineering => pos2([290., 585., 880.][i % 3], if i < 3 { 300. } else { 485. }),
            Room::Conference => pos2(if i.is_multiple_of(2) { 1200. } else { 1514. }, [255., 352., 445.][i / 2]),
            Room::Review => pos2([814., 933., 698., 1050.][i], 912.),
            Room::Lounge => {
                [pos2(165., 884.), pos2(493., 908.), pos2(275., 846.), pos2(590., 840.), pos2(394., 837.)][i]
            }
        }
    }

    /// From the main corridor to the station. The two narrow aisles between
    /// desk columns and the door in the south glass wall are the only entries.
    fn spur(self) -> Vec<Pos2> {
        let end = self.at();
        let mut points = match self.room {
            Room::Engineering if end.y < 400. => {
                let x = if end.x > 600. { 738. } else { 440. };
                vec![pos2(x, 540.), pos2(x, 310.), pos2(end.x, 310.)]
            }
            Room::Engineering => vec![pos2(end.x, 540.)],
            Room::Conference => vec![pos2(1360., 540.), pos2(1360., 440.), pos2(end.x, 440.)],
            Room::Review => vec![pos2(1132., 540.), pos2(1132., 912.)],
            Room::Lounge => vec![pos2(603., 540.), pos2(603., 923.), pos2(end.x, 923.)],
        };
        points.push(end);
        points
    }
}

pub(super) struct Walk {
    pub at: Pos2,
    pub seat: Seat,
    pub left: bool,
    // Reversed for pop(). Replanning keeps the current partial segment.
    path: Vec<Pos2>,
}

impl Walk {
    pub fn new(seat: Seat) -> Self {
        Self { at: seat.at(), seat, left: false, path: vec![] }
    }

    pub fn moving(&self) -> bool {
        !self.path.is_empty()
    }

    pub fn route(&mut self, goal: Seat) {
        if self.seat == goal {
            return;
        }
        let mut route = vec![self.at];
        // Fold backtracking out of the combined route, including an interrupted
        // journey. Collinear points lie on the same traversable segment.
        for p in self.path.iter().rev().copied().chain(self.seat.spur().into_iter().rev()).chain(goal.spur()) {
            if route.last() == Some(&p) {
                continue;
            }
            while let [.., a, b] = route.as_slice() {
                if (a.x == b.x && b.x == p.x) || (a.y == b.y && b.y == p.y) {
                    route.pop();
                } else {
                    break;
                }
            }
            if route.last() != Some(&p) {
                route.push(p);
            }
        }
        self.path = route.into_iter().skip(1).rev().collect();
        self.seat = goal;
    }

    pub fn advance(&mut self, dt: f32, animate: bool) {
        if !animate {
            self.at = self.seat.at();
            self.path.clear();
            return;
        }
        let mut travel = dt * 325.;
        while let Some(&point) = self.path.last() {
            let delta = point - self.at;
            if delta.x != 0. {
                self.left = delta.x < 0.;
            }
            if delta.length() > travel {
                self.at += delta.normalized() * travel;
                break;
            }
            self.at = point;
            self.path.pop();
            travel -= delta.length();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seats() -> Vec<Seat> {
        [Room::Engineering, Room::Conference, Room::Review, Room::Lounge]
            .into_iter()
            .flat_map(|room| (0..room.capacity()).map(move |index| Seat { room, index }))
            .collect()
    }

    #[test]
    fn every_pair_is_connected_through_the_door_and_aisles() {
        for from in seats() {
            for goal in seats() {
                let mut walk = Walk::new(from);
                walk.route(goal);
                for _ in 0..550 {
                    let old = walk.at;
                    walk.advance(0.02, true);
                    assert!(walk.at.distance(old) <= 6.51);
                    if (old.y < 500.) != (walk.at.y < 500.) && walk.at.x > 1045. {
                        assert!((1290.0..1430.0).contains(&walk.at.x));
                    }
                    assert!(
                        !(walk.at.y > 326.
                            && walk.at.y < 460.
                            && walk.at.x < 1020.
                            && ![440., 738.].contains(&walk.at.x))
                    );
                    if !walk.moving() {
                        break;
                    }
                }
                assert_eq!(walk.at, goal.at());
            }
        }
    }

    #[test]
    fn retarget_mid_walk_and_reduce_motion() {
        let mut walker = Walk::new(Seat { room: Room::Engineering, index: 0 });
        let review = Seat { room: Room::Review, index: 2 };
        walker.route(review);
        walker.advance(0.3, true);
        let mid = walker.at;
        let lounge = Seat { room: Room::Lounge, index: 0 };
        walker.route(lounge);
        assert_eq!(walker.at, mid);
        walker.advance(0., false);
        assert_eq!(walker.at, lounge.at());
        assert!(!walker.moving());
    }
}
