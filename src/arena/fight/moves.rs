//! The choreography of the duel: what both fighters do at which second of a move.

use super::{Burst, Pose};

/// Fighter action from `at` until the next key.
#[derive(Clone, Copy)]
pub(super) struct Key {
    pub at: f32,
    pub pose: Pose,
    /// How far it has come. For the attacker 0 is home, 1 in front of the enemy and 2 behind it.
    /// For the defender it is the distance it was pushed back.
    pub go: f32,
    /// Jump arc height to next key.
    pub arc: f32,
    /// How high it floats.
    pub high: f32,
}

const fn key(at: f32, pose: Pose, go: f32, arc: f32) -> Key {
    Key { at, pose, go, arc, high: 0.0 }
}

const fn aloft(at: f32, pose: Pose, go: f32, high: f32) -> Key {
    Key { at, pose, go, arc: 0.0, high }
}

#[derive(Clone, Copy)]
pub(super) struct Blow {
    pub at: f32,
    pub power: f32,
    pub burst: Burst,
    pub heavy: bool,
}

pub(super) struct Move {
    pub attacker: &'static [Key],
    pub defender: &'static [Key],
    pub blows: &'static [Blow],
    pub length: f32,
}

const fn blow(at: f32, power: f32, burst: Burst, heavy: bool) -> Blow {
    Blow { at, power, burst, heavy }
}

const CUT: Move = Move {
    attacker: &[
        key(0.0, Pose::Dash, 0.0, 0.0),
        key(0.20, Pose::Raise, 1.0, 0.0),
        key(0.31, Pose::Chop, 1.0, 0.0),
        key(0.52, Pose::Guard, 1.0, 16.0),
        key(0.76, Pose::Land, 0.0, 0.0),
        key(0.86, Pose::Idle, 0.0, 0.0),
    ],
    defender: &[
        key(0.0, Pose::Idle, 0.0, 0.0),
        key(0.31, Pose::HitFace, 0.0, 0.0),
        key(0.40, Pose::HitFace, 9.0, 0.0),
        key(0.60, Pose::Idle, 9.0, 0.0),
        key(0.80, Pose::Idle, 0.0, 0.0),
    ],
    blows: &[blow(0.31, 0.6, Burst::Slash, false)],
    length: 0.95,
};

const COMBO: Move = Move {
    attacker: &[
        key(0.0, Pose::Dash, 0.0, 0.0),
        key(0.20, Pose::Raise, 1.0, 0.0),
        key(0.28, Pose::Chop, 1.0, 0.0),
        key(0.46, Pose::Thrust, 1.06, 0.0),
        key(0.66, Pose::Kick, 1.12, 0.0),
        key(0.90, Pose::Guard, 1.1, 20.0),
        key(1.18, Pose::Land, 0.0, 0.0),
        key(1.28, Pose::Idle, 0.0, 0.0),
    ],
    defender: &[
        key(0.0, Pose::Idle, 0.0, 0.0),
        key(0.28, Pose::HitFace, 0.0, 0.0),
        key(0.46, Pose::HitBelly, 5.0, 0.0),
        key(0.66, Pose::HitFace, 8.0, 5.0),
        key(0.86, Pose::Land, 28.0, 0.0),
        key(1.10, Pose::Idle, 28.0, 0.0),
        key(1.34, Pose::Idle, 0.0, 0.0),
    ],
    blows: &[
        blow(0.28, 0.45, Burst::Slash, false),
        blow(0.46, 0.4, Burst::Spark, false),
        blow(0.66, 0.65, Burst::Spark, true),
    ],
    length: 1.4,
};

/// Sky dive with lightning bolt.
const SKYFALL: Move = Move {
    attacker: &[
        key(0.0, Pose::Roar, 0.0, 0.0),
        key(0.62, Pose::Leap, 0.0, 74.0),
        key(1.04, Pose::Chop, 1.0, 0.0),
        key(1.50, Pose::Guard, 1.0, 20.0),
        key(1.80, Pose::Land, 0.0, 0.0),
        key(1.92, Pose::Idle, 0.0, 0.0),
    ],
    defender: &[
        key(0.0, Pose::Idle, 0.0, 0.0),
        key(0.62, Pose::Guard, 0.0, 0.0),
        key(1.04, Pose::Thrown, 0.0, 30.0),
        key(1.40, Pose::Down, 40.0, 0.0),
        key(1.90, Pose::Land, 40.0, 0.0),
        key(2.06, Pose::Idle, 40.0, 0.0),
        key(2.30, Pose::Idle, 0.0, 0.0),
    ],
    blows: &[blow(1.04, 1.5, Burst::Bolt, true)],
    length: 2.35,
};

/// Rising slash igniting target.
const UPPERCUT: Move = Move {
    attacker: &[
        key(0.0, Pose::Roar, 0.0, 0.0),
        key(0.60, Pose::Dash, 0.0, 0.0),
        key(0.76, Pose::Thrust, 1.0, 0.0),
        key(0.94, Pose::Leap, 1.0, 46.0),
        key(1.44, Pose::Guard, 1.0, 14.0),
        key(1.70, Pose::Land, 0.0, 0.0),
        key(1.80, Pose::Idle, 0.0, 0.0),
    ],
    defender: &[
        key(0.0, Pose::Idle, 0.0, 0.0),
        key(0.76, Pose::HitBelly, 3.0, 0.0),
        key(0.94, Pose::Thrown, 3.0, 62.0),
        key(1.52, Pose::Down, 30.0, 0.0),
        key(1.94, Pose::Land, 30.0, 0.0),
        key(2.08, Pose::Idle, 30.0, 0.0),
        key(2.30, Pose::Idle, 0.0, 0.0),
    ],
    blows: &[blow(0.76, 0.5, Burst::Spark, false), blow(0.94, 1.1, Burst::Fire, true)],
    length: 2.35,
};

/// Five thrusts, then out behind the enemy.
const FLURRY: Move = Move {
    attacker: &[
        key(0.0, Pose::Roar, 0.0, 0.0),
        key(0.55, Pose::Dash, 0.0, 0.0),
        key(0.70, Pose::Thrust, 1.0, 0.0),
        key(0.80, Pose::Raise, 0.95, 0.0),
        key(0.86, Pose::Chop, 1.0, 0.0),
        key(0.96, Pose::Raise, 0.95, 0.0),
        key(1.02, Pose::Thrust, 1.05, 0.0),
        key(1.12, Pose::Raise, 1.0, 0.0),
        key(1.18, Pose::Chop, 1.05, 0.0),
        key(1.34, Pose::Dash, 1.0, 0.0),
        key(1.46, Pose::Chop, 1.9, 0.0),
        key(1.80, Pose::Leap, 1.9, 58.0),
        key(2.20, Pose::Land, 0.0, 0.0),
        key(2.30, Pose::Idle, 0.0, 0.0),
    ],
    defender: &[
        key(0.0, Pose::Idle, 0.0, 0.0),
        key(0.70, Pose::HitBelly, 0.0, 0.0),
        key(0.86, Pose::HitFace, 2.0, 0.0),
        key(1.02, Pose::HitBelly, 3.0, 0.0),
        key(1.18, Pose::HitFace, 5.0, 0.0),
        key(1.46, Pose::HitBelly, 5.0, 0.0),
        key(1.62, Pose::Dazed, 5.0, 0.0),
        key(2.10, Pose::Idle, 5.0, 0.0),
        key(2.30, Pose::Idle, 0.0, 0.0),
    ],
    blows: &[
        blow(0.70, 0.25, Burst::Spark, false),
        blow(0.86, 0.25, Burst::Slash, false),
        blow(1.02, 0.25, Burst::Spark, false),
        blow(1.18, 0.25, Burst::Slash, false),
        blow(1.46, 0.7, Burst::Slash, true),
    ],
    length: 2.4,
};

/// Both run at each other and the weapons lock.
const CLASH: Move = Move {
    attacker: &[
        key(0.0, Pose::Dash, 0.0, 0.0),
        key(0.20, Pose::Chop, 0.5, 0.0),
        key(0.42, Pose::Raise, 0.47, 0.0),
        key(0.52, Pose::Chop, 0.5, 0.0),
        key(0.72, Pose::Raise, 0.47, 0.0),
        key(0.80, Pose::Thrust, 0.52, 0.0),
        key(1.04, Pose::Guard, 0.54, 0.0),
        key(1.46, Pose::Guard, 0.5, 30.0),
        key(1.84, Pose::Land, 0.0, 0.0),
        key(1.94, Pose::Idle, 0.0, 0.0),
    ],
    defender: &[],
    blows: &[
        blow(0.20, 0.0, Burst::Spark, false),
        blow(0.52, 0.0, Burst::Spark, false),
        blow(0.80, 0.0, Burst::Spark, false),
        blow(1.04, 0.0, Burst::Spark, true),
        blow(1.24, 0.0, Burst::Spark, false),
        blow(1.44, 0.0, Burst::Spark, true),
    ],
    length: 2.05,
};

const CHARGE: Move = Move {
    attacker: &[key(0.0, Pose::Roar, 0.0, 0.0), key(0.85, Pose::Idle, 0.0, 0.0)],
    defender: &[key(0.0, Pose::Idle, 0.0, 0.0), key(0.2, Pose::Guard, 0.0, 0.0), key(0.8, Pose::Idle, 0.0, 0.0)],
    blows: &[],
    length: 0.95,
};

const STUMBLE: Move = Move {
    attacker: &[
        key(0.0, Pose::HitBelly, 0.0, 0.0),
        key(0.25, Pose::Dazed, 0.0, 0.0),
        key(1.05, Pose::Idle, 0.0, 0.0),
    ],
    defender: &[],
    blows: &[],
    length: 1.15,
};

/// A ray across the whole floor.
const BEAM: Move = Move {
    attacker: &[
        key(0.0, Pose::Roar, 0.0, 0.0),
        key(0.80, Pose::Thrust, 0.0, 0.0),
        key(1.92, Pose::Guard, 0.0, 0.0),
        key(2.30, Pose::Idle, 0.0, 0.0),
    ],
    defender: &[
        key(0.0, Pose::Idle, 0.0, 0.0),
        key(0.50, Pose::Guard, 0.0, 0.0),
        key(0.94, Pose::HitBelly, 0.0, 0.0),
        key(1.10, Pose::HitFace, 8.0, 0.0),
        key(1.26, Pose::HitBelly, 16.0, 0.0),
        key(1.42, Pose::HitFace, 24.0, 0.0),
        key(1.58, Pose::HitBelly, 30.0, 0.0),
        key(1.76, Pose::Thrown, 36.0, 38.0),
        key(2.12, Pose::Down, 66.0, 0.0),
        key(2.54, Pose::Land, 66.0, 0.0),
        key(2.68, Pose::Idle, 66.0, 0.0),
        key(3.00, Pose::Idle, 0.0, 0.0),
    ],
    blows: &[
        blow(0.94, 0.2, Burst::Spark, false),
        blow(1.10, 0.2, Burst::Spark, false),
        blow(1.26, 0.2, Burst::Spark, false),
        blow(1.42, 0.2, Burst::Spark, false),
        blow(1.58, 0.2, Burst::Spark, false),
        blow(1.76, 0.9, Burst::Fire, true),
    ],
    length: 3.05,
};
/// When the ray leaves the weapon and when it ends.
pub(super) const RAY: (f32, f32) = (0.86, 1.86);

/// The enemy is thrown up, hit from all sides out of thin air, and smashed into the ground.
const RAVE: Move = Move {
    attacker: &[
        key(0.0, Pose::Roar, 0.0, 0.0),
        key(0.55, Pose::Dash, 0.0, 0.0),
        key(0.70, Pose::Leap, 1.0, 0.0),
        aloft(0.84, Pose::Gone, 1.0, 50.0),
        aloft(0.98, Pose::Thrust, 0.95, 54.0),
        aloft(1.08, Pose::Gone, 1.0, 54.0),
        aloft(1.18, Pose::Chop, 2.0, 60.0),
        aloft(1.28, Pose::Gone, 2.0, 60.0),
        aloft(1.36, Pose::Kick, 1.0, 46.0),
        aloft(1.46, Pose::Gone, 1.0, 46.0),
        aloft(1.54, Pose::Thrust, 2.05, 58.0),
        aloft(1.64, Pose::Gone, 1.5, 80.0),
        aloft(1.74, Pose::Raise, 1.4, 78.0),
        aloft(1.90, Pose::Chop, 1.4, 72.0),
        aloft(2.04, Pose::Leap, 1.2, 62.0),
        key(2.44, Pose::Land, 0.0, 0.0),
        key(2.56, Pose::Idle, 0.0, 0.0),
    ],
    defender: &[
        key(0.0, Pose::Idle, 0.0, 0.0),
        key(0.70, Pose::Thrown, 0.0, 0.0),
        aloft(0.86, Pose::Thrown, 0.0, 52.0),
        aloft(0.98, Pose::HitBelly, 3.0, 54.0),
        aloft(1.18, Pose::HitFace, 0.0, 56.0),
        aloft(1.36, Pose::HitBelly, 3.0, 54.0),
        aloft(1.54, Pose::HitFace, 0.0, 56.0),
        aloft(1.90, Pose::Thrown, 0.0, 54.0),
        key(2.00, Pose::Down, 0.0, 0.0),
        key(2.62, Pose::Land, 0.0, 0.0),
        key(2.78, Pose::Idle, 0.0, 0.0),
    ],
    blows: &[
        blow(0.70, 0.35, Burst::Spark, false),
        blow(0.98, 0.2, Burst::Spark, false),
        blow(1.18, 0.2, Burst::Slash, false),
        blow(1.36, 0.2, Burst::Spark, false),
        blow(1.54, 0.2, Burst::Slash, false),
        blow(1.90, 0.3, Burst::Slash, false),
        blow(2.00, 0.8, Burst::Dust, true),
    ],
    length: 3.0,
};

/// One cut on the way past the enemy. A breath later the world comes apart along it.
const SEVER: Move = Move {
    attacker: &[
        key(0.0, Pose::Guard, 0.0, 0.0),
        key(0.80, Pose::Dash, 0.0, 0.0),
        key(0.86, Pose::Gone, 0.3, 0.0),
        key(0.96, Pose::Chop, 2.5, 0.0),
        key(2.00, Pose::Leap, 2.5, 60.0),
        key(2.46, Pose::Land, 0.0, 0.0),
        key(2.58, Pose::Idle, 0.0, 0.0),
    ],
    defender: &[
        key(0.0, Pose::Idle, 0.0, 0.0),
        key(0.30, Pose::Guard, 0.0, 0.0),
        key(1.50, Pose::HitFace, 0.0, 0.0),
        key(1.90, Pose::Thrown, 0.0, 26.0),
        key(2.20, Pose::Down, 24.0, 0.0),
        key(2.62, Pose::Land, 24.0, 0.0),
        key(2.76, Pose::Idle, 24.0, 0.0),
        key(3.04, Pose::Idle, 0.0, 0.0),
    ],
    blows: &[blow(1.50, 1.4, Burst::Slash, true)],
    length: 3.1,
};
/// Cut, screen-split, and reassemble timestamps.
pub(super) const CUT_THROUGH: (f32, f32, f32) = (0.86, 1.50, 1.92);

/// Too fast to see: only the hits show, all over the place.
const BLITZ: Move = Move {
    attacker: &[
        key(0.0, Pose::Dash, 0.0, 0.0),
        key(0.18, Pose::Gone, 0.5, 0.0),
        key(1.74, Pose::Chop, 0.5, 0.0),
        key(2.02, Pose::Guard, 0.5, 30.0),
        key(2.40, Pose::Land, 0.0, 0.0),
        key(2.50, Pose::Idle, 0.0, 0.0),
    ],
    defender: &[],
    blows: &[
        blow(0.20, 0.0, Burst::Spark, false),
        blow(0.34, 0.0, Burst::Spark, false),
        blow(0.46, 0.0, Burst::Spark, false),
        blow(0.58, 0.0, Burst::Spark, false),
        blow(0.70, 0.0, Burst::Spark, false),
        blow(0.80, 0.0, Burst::Spark, false),
        blow(0.90, 0.0, Burst::Spark, false),
        blow(1.00, 0.0, Burst::Spark, false),
        blow(1.10, 0.0, Burst::Spark, false),
        blow(1.20, 0.0, Burst::Spark, false),
        blow(1.32, 0.0, Burst::Spark, false),
        blow(1.44, 0.0, Burst::Spark, false),
        blow(1.56, 0.0, Burst::Spark, false),
        blow(1.74, 0.0, Burst::Spark, true),
    ],
    length: 2.6,
};

/// Two rays meet and push each other back and forth until they burst.
const STRUGGLE: Move = Move {
    attacker: &[
        key(0.0, Pose::Roar, 0.0, 0.0),
        key(0.80, Pose::Thrust, 0.0, 0.0),
        key(2.50, Pose::Thrown, 0.0, 34.0),
        key(2.86, Pose::Land, -0.35, 0.0),
        key(3.06, Pose::Idle, -0.35, 0.0),
        key(3.30, Pose::Idle, 0.0, 0.0),
    ],
    defender: &[],
    blows: &[
        blow(1.00, 0.0, Burst::Spark, false),
        blow(1.30, 0.0, Burst::Spark, false),
        blow(1.60, 0.0, Burst::Spark, false),
        blow(1.90, 0.0, Burst::Spark, false),
        blow(2.20, 0.0, Burst::Spark, false),
        blow(2.50, 0.0, Burst::Fire, true),
    ],
    length: 3.35,
};
pub(super) const STRUGGLE_ENDS: f32 = 2.50;

/// The end: a beating from the front, blows from everywhere, one last cut, and a kick into the sky.
pub(super) const FINISH: Move = Move {
    attacker: &[
        key(0.0, Pose::Idle, 0.0, 0.0),
        key(1.15, Pose::Roar, 0.0, 0.0),
        key(2.05, Pose::Dash, 0.0, 0.0),
        key(2.20, Pose::Raise, 1.0, 0.0),
        key(2.28, Pose::Chop, 1.0, 0.0),
        key(2.46, Pose::Thrust, 1.05, 0.0),
        key(2.64, Pose::Raise, 1.0, 0.0),
        key(2.70, Pose::Chop, 1.05, 0.0),
        key(2.90, Pose::Gone, 1.0, 0.0),
        key(2.98, Pose::Thrust, 0.95, 0.0),
        key(3.08, Pose::Gone, 1.0, 0.0),
        key(3.15, Pose::Chop, 2.05, 0.0),
        key(3.24, Pose::Gone, 2.0, 0.0),
        key(3.30, Pose::Kick, 1.0, 0.0),
        key(3.40, Pose::Gone, 1.0, 0.0),
        key(3.46, Pose::Thrust, 2.05, 0.0),
        key(3.60, Pose::Gone, 1.0, 0.0),
        key(3.70, Pose::Guard, 0.2, 0.0),
        key(LAST_CUT.0, Pose::Gone, 0.3, 0.0),
        key(4.04, Pose::Chop, 2.5, 0.0),
        key(4.86, Pose::Dash, 2.5, 0.0),
        key(4.98, Pose::Raise, 2.0, 0.0),
        key(KICK, Pose::Kick, 2.0, 0.0),
        key(5.60, Pose::Idle, 2.0, 0.0),
        key(VICTORY, Pose::Win, 2.0, 0.0),
    ],
    defender: &[
        key(0.0, Pose::Dazed, 0.0, 0.0),
        key(2.28, Pose::HitFace, 0.0, 0.0),
        key(2.46, Pose::HitBelly, 2.0, 0.0),
        key(2.70, Pose::HitFace, 4.0, 0.0),
        key(2.98, Pose::HitBelly, 4.0, 0.0),
        key(3.15, Pose::HitFace, 1.0, 0.0),
        key(3.30, Pose::HitBelly, 4.0, 0.0),
        key(3.46, Pose::HitFace, 1.0, 0.0),
        key(3.66, Pose::Dazed, 1.0, 0.0),
        key(LAST_CUT.1, Pose::HitFace, 1.0, 0.0),
        key(4.86, Pose::Dazed, 0.0, 0.0),
    ],
    blows: &[
        blow(2.28, 0.0, Burst::Slash, false),
        blow(2.46, 0.0, Burst::Spark, false),
        blow(2.70, 0.0, Burst::Slash, true),
        blow(2.98, 0.0, Burst::Spark, false),
        blow(3.15, 0.0, Burst::Slash, false),
        blow(3.30, 0.0, Burst::Spark, false),
        blow(3.46, 0.0, Burst::Spark, false),
        blow(LAST_CUT.1, 0.0, Burst::Slash, true),
        blow(KICK, 0.0, Burst::Spark, true),
    ],
    length: f32::INFINITY,
};

/// As [`CUT_THROUGH`], in the time of [`FINISH`].
pub(super) const LAST_CUT: (f32, f32, f32) = (3.94, 4.50, 4.90);
pub(super) const KICK: f32 = 5.08;
/// The loser is gone from the sky, twinkles there, and comes down again.
pub(super) const STAR: (f32, f32) = (KICK + 0.42, KICK + 1.05);
pub(super) const FALL: f32 = KICK + 1.35;
/// Loser hits pit floor.
pub(super) const SPLASH: f32 = FALL + 0.34;
pub(super) const FED: f32 = SPLASH + 1.8;
pub(super) const VICTORY: f32 = FED + 0.2;
/// The face-off before the fighters come in.
pub(super) const FACE_OFF: f32 = 1.9;
/// When the thumb turns, and when the picture goes back to the fighters.
pub(super) const THUMB: f32 = 1.35;
pub(super) const JUDGED: f32 = 2.9;
/// A technique starts this long before its first move.
pub(super) const CUT_IN: f32 = 0.35;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Art {
    Cut,
    Combo,
    Skyfall,
    Uppercut,
    Flurry,
    Beam,
    Rave,
    Sever,
    Clash,
    Blitz,
    Struggle,
    Charge,
    Stumble,
    Heal,
}

impl Art {
    /// Special moves and top-banner titles.
    pub const TECHNIQUES: [(Self, &str); 6] = [
        (Self::Skyfall, "Thunder"),
        (Self::Uppercut, "Inferno"),
        (Self::Flurry, "Flurry"),
        (Self::Beam, "Cannon"),
        (Self::Rave, "Cyclone"),
        (Self::Sever, "Worldsplitter"),
    ];

    pub fn is_technique(self) -> bool {
        Self::TECHNIQUES.iter().any(|(art, _)| *art == self)
    }

    /// Both fighters do the same.
    pub fn is_mutual(self) -> bool {
        matches!(self, Self::Clash | Self::Blitz | Self::Struggle)
    }

    pub fn moves(self) -> &'static Move {
        match self {
            Self::Cut => &CUT,
            Self::Combo => &COMBO,
            Self::Skyfall => &SKYFALL,
            Self::Uppercut => &UPPERCUT,
            Self::Flurry => &FLURRY,
            Self::Beam => &BEAM,
            Self::Rave => &RAVE,
            Self::Sever => &SEVER,
            Self::Clash => &CLASH,
            Self::Blitz => &BLITZ,
            Self::Struggle => &STRUGGLE,
            Self::Charge | Self::Heal => &CHARGE,
            Self::Stumble => &STUMBLE,
        }
    }
}
