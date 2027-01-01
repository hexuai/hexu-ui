//! The duel behind the arena picture: who stands where, in which pose, and what just hit.
//!
//! Nothing here draws. Lengths are art pixels: `x` runs from the middle of the floor to the right,
//! `lift` is the height above it. What the agents stream decides the moves; the health bars are
//! show and never reach zero before the judge has ruled.

mod antics;
pub mod audio;
mod moves;

pub use antics::{Letters, Prop, Speaker, WISH};
use antics::Antics;
use moves::{Art, Blow, CUT_IN, CUT_THROUGH, FACE_OFF, FALL, FED, FINISH, JUDGED, KICK, Key, LAST_CUT, Move, RAY, SPLASH, STAR};
use moves::{STRUGGLE_ENDS, THUMB, VICTORY};
use std::collections::VecDeque;

pub const MAX_HP: i32 = 999;
/// Where a fighter waits for its turn, left and right of the middle.
pub const HOME: f32 = 92.0;
/// The gap between two fighters whose weapons meet.
const REACH: f32 = 34.0;
/// Blows before the verdict stop here.
const LAST_HP: i32 = 40;
/// Below this a fighter gets its breath back instead of striking.
const WEARY_HP: i32 = 190;
const MOST_BEATS: usize = 6;
const LONGEST_STEP: f32 = 0.05;
/// Out of the picture above.
const SKY: f32 = 230.0;
/// No one stops further from the middle after a run past the enemy.
const OUTMOST: f32 = 172.0;
/// Pit depth below floor (negative `lift`).
pub const PIT_DEPTH: f32 = 70.0;
/// Reply characters per strike.
const STRIKE_CHARS: usize = 90;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Pose {
    #[default]
    Idle,
    Walk,
    Dash,
    Guard,
    Raise,
    Chop,
    Thrust,
    Kick,
    Leap,
    Roar,
    Land,
    HitFace,
    HitBelly,
    Dazed,
    Thrown,
    Down,
    Win,
    /// Too fast to be seen.
    Gone,
}

/// Something an agent did that its fighter acts out.
#[derive(Clone, Debug, PartialEq)]
pub enum Beat {
    Strike,
    Charge,
    /// A tool call, by the name of the tool.
    Technique(String),
    Stumble,
}

/// What an agent streams, boiled down to moves.
#[derive(Default)]
pub struct Activity {
    beats: VecDeque<Beat>,
    written: usize,
    last_call: String,
    pub doing: Option<Doing>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Doing {
    Thinking,
    Writing,
    Tool(String),
}

impl Activity {
    pub fn wrote(&mut self, chars: usize) {
        self.doing = Some(Doing::Writing);
        self.written += chars;
        while self.written >= STRIKE_CHARS {
            self.written -= STRIKE_CHARS;
            if self.beats.len() >= MOST_BEATS {
                self.written = 0;
                break;
            }
            self.beats.push_back(Beat::Strike);
        }
    }

    pub fn thought(&mut self) {
        if self.doing != Some(Doing::Thinking) {
            self.doing = Some(Doing::Thinking);
            self.push(Beat::Charge);
        }
    }

    /// Updates of one call count once.
    pub fn used_tool(&mut self, call: &str, name: &str) {
        self.doing = Some(Doing::Tool(name.to_owned()));
        if call.is_empty() || self.last_call != call {
            call.clone_into(&mut self.last_call);
            self.push(Beat::Technique(name.to_owned()));
        }
    }

    pub fn erred(&mut self) {
        self.push(Beat::Stumble);
    }

    /// A tool call is acted out at once, everything else in turn.
    fn next(&mut self) -> Option<Beat> {
        let technique = self.beats.iter().position(|beat| matches!(beat, Beat::Technique(_)));
        self.beats.remove(technique.unwrap_or(0))
    }

    /// Keep newest beats so unwatched fights don't replay backlog.
    fn push(&mut self, beat: Beat) {
        if self.beats.len() >= MOST_BEATS {
            self.beats.pop_front();
        }
        self.beats.push_back(beat);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Corner {
    Arriving,
    Fighting,
    /// Kneels until the user answers its agent.
    Waiting,
    /// Has its proposal ready and only defends itself.
    Done,
    Fallen,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ruling {
    None,
    Deliberating,
    Winner(usize),
    Tie,
    /// The round ended without a verdict.
    NoContest,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Bout {
    pub corners: [Corner; 2],
    pub ruling: Ruling,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Banner {
    Versus,
    Fight,
    Finish,
    Pit,
    Victory,
    Spared,
    NoContest,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Thumb {
    Calm,
    Sideways,
    Down,
    Up,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Burst {
    Slash,
    Spark,
    Bolt,
    Fire,
    Dust,
}

pub struct Fx {
    pub burst: Burst,
    pub x: f32,
    pub lift: f32,
    pub flip: bool,
    pub size: f32,
    pub age: f32,
    pub life: f32,
}

pub struct Mote {
    pub x: f32,
    pub lift: f32,
    vx: f32,
    vy: f32,
    pub age: f32,
    pub life: f32,
    pub kind: MoteKind,
    pub seed: f32,
}

/// A shock wave, flat on the floor or upright in the air.
pub struct Ring {
    pub x: f32,
    pub lift: f32,
    pub flat: bool,
    pub reach: f32,
    pub age: f32,
}

pub const RING_LIFE: f32 = 0.42;

/// A word that a blow makes.
pub struct Shout {
    pub word: Word,
    pub x: f32,
    pub lift: f32,
    pub age: f32,
    pub life: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Word {
    Latin(&'static str),
    /// The rumble of gathering power.
    Go,
    /// A great thud.
    Don,
}

/// Broken ground that stays for a while.
pub struct Crack {
    pub x: f32,
    pub age: f32,
}

pub const CRACK_LIFE: f32 = 3.0;

/// The way of a fighter who moves too fast to be seen.
pub struct Streak {
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub side: usize,
    pub age: f32,
}

pub const STREAK_LIFE: f32 = 0.2;

/// Lines that rush towards a blow.
#[derive(Clone, Copy)]
pub struct Focus {
    pub x: f32,
    pub lift: f32,
    /// From 1 to 0.
    pub left: f32,
}

/// Power that leaves a weapon.
pub struct Ray {
    pub side: usize,
    pub from: (f32, f32),
    /// Ray endpoint (equals `from.0` while still an orb).
    pub to: f32,
    /// 0 to 1, of the ball or of the ray.
    pub power: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MoteKind {
    Spark,
    Rock,
    Petal,
    Heal,
    Heart,
    Note,
    Coin,
    /// What is left of a tomato.
    Juice,
}

pub struct Number {
    pub text: String,
    pub x: f32,
    pub lift: f32,
    pub age: f32,
    pub kind: NumberKind,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NumberKind {
    Hit,
    Heavy,
    Blocked,
    Heal,
}

#[derive(Clone, Copy, Debug)]
pub struct Ghost {
    pub pose: Pose,
    pub x: f32,
    pub lift: f32,
    pub left: bool,
    pub age: f32,
}

pub struct Fighter {
    pub hp: i32,
    /// Lags behind `hp` to animate damage.
    pub shown_hp: f32,
    pub gauge: f32,
    pub pose: Pose,
    pub x: f32,
    pub lift: f32,
    /// Looks to the left.
    pub left: bool,
    /// Glows while it gathers strength, 0 to 1.
    pub aura: f32,
    /// Just hit, 1 fading to 0.
    pub struck: f32,
    /// Out of sight: under the beasts.
    pub gone: bool,
    pub ghosts: Vec<Ghost>,
    /// Taller and thinner above 0, flat and wide below. Swings back like rubber.
    pub squash: f32,
    /// How much its speed smears it sideways, 0 to 1.
    pub smear: f32,
    swing: f32,
    was: (Pose, f32, f32),
    charged: bool,
}

impl Fighter {
    fn new(side: usize) -> Self {
        Self {
            hp: MAX_HP,
            shown_hp: MAX_HP as f32,
            gauge: [0.45, 0.2][side],
            pose: Pose::Idle,
            x: home(side),
            lift: 0.0,
            left: side == 1,
            aura: 0.0,
            struck: 0.0,
            gone: false,
            ghosts: Vec::new(),
            squash: 0.0,
            smear: 0.0,
            swing: 0.0,
            was: (Pose::Idle, home(side), 0.0),
            charged: false,
        }
    }
}

fn home(side: usize) -> f32 {
    [-HOME, HOME][side]
}

struct Act {
    art: Art,
    who: usize,
    t: f32,
    landed: usize,
    blocked: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    /// Both wait for a round to start.
    Lobby,
    Entering,
    Fighting,
    /// The judge shows the thumb: down for the loser of this winner, or up.
    Judgement(Option<usize>),
    Finale(usize),
    Spared,
    NoContest,
}

pub struct Fight {
    phase: Phase,
    /// Time in this phase. Stands still while a blow freezes the picture.
    since: f32,
    /// Seconds the picture has run, whatever happens on it.
    pub time: f32,
    pub fighters: [Fighter; 2],
    act: Option<Act>,
    rest: f32,
    freeze: f32,
    pub shake: f32,
    /// White-out after a heavy blow, 1 fading to 0.
    pub flash: f32,
    /// The picture turns to silhouettes for this long.
    pub impact: f32,
    pub fx: Vec<Fx>,
    pub motes: Vec<Mote>,
    pub numbers: Vec<Number>,
    /// The place around the head that the next number takes.
    place: usize,
    pub rings: Vec<Ring>,
    pub shouts: Vec<Shout>,
    pub cracks: Vec<Crack>,
    pub streaks: Vec<Streak>,
    pub focus: Option<Focus>,
    /// Until when the picture may not flash again.
    calm: f32,
    technique: Option<(String, f32)>,
    /// The place in [`Art::TECHNIQUES`] of the last one shown.
    latest: usize,
    finish_landed: usize,
    /// The one-off event of this phase has happened.
    marked: bool,
    ghost_wait: f32,
    seed: u32,
    corners: [Corner; 2],
    deliberating: bool,
    /// What clicks on the stage have set off.
    antics: Antics,
}

impl Ray {
    /// Still a ball at the weapon.
    fn ball(self) -> Self {
        Self { to: self.from.0, ..self }
    }
}

impl Fight {
    /// Two fighters who wait for a round.
    pub fn lobby() -> Self {
        Self { phase: Phase::Lobby, ..Self::new(1) }
    }

    pub fn new(seed: u32) -> Self {
        Self {
            phase: Phase::Entering,
            since: 0.0,
            time: 0.0,
            fighters: [Fighter::new(0), Fighter::new(1)],
            act: None,
            rest: 0.5,
            freeze: 0.0,
            shake: 0.0,
            flash: 0.0,
            impact: 0.0,
            fx: Vec::new(),
            motes: Vec::new(),
            numbers: Vec::new(),
            place: 0,
            rings: Vec::new(),
            shouts: Vec::new(),
            cracks: Vec::new(),
            streaks: Vec::new(),
            focus: None,
            calm: 0.0,
            technique: None,
            latest: seed as usize % Art::TECHNIQUES.len(),
            finish_landed: 0,
            marked: false,
            ghost_wait: 0.0,
            seed: seed | 1,
            corners: [Corner::Arriving; 2],
            deliberating: false,
            antics: Antics::default(),
        }
    }

    fn chance(&mut self) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        (self.seed >> 8) as f32 / (1 << 24) as f32
    }

    pub fn winner(&self) -> Option<usize> {
        match self.phase {
            Phase::Finale(winner) => Some(winner),
            _ => None,
        }
    }

    /// Whom the close-up of the judge is about to name.
    pub fn sentence(&self) -> Option<usize> {
        match self.phase {
            Phase::Judgement(winner) => winner,
            _ => None,
        }
    }

    /// The judge has ruled, but the picture has yet to show it.
    pub fn in_suspense(&self, ruling: Ruling) -> bool {
        let told = match self.phase {
            Phase::Lobby | Phase::Entering | Phase::Fighting => false,
            Phase::Judgement(_) => self.since > THUMB,
            Phase::Finale(_) | Phase::Spared | Phase::NoContest => true,
        };
        matches!(ruling, Ruling::Winner(_) | Ruling::Tie) && !told
    }

    pub fn thumb_time(&self) -> f32 {
        THUMB
    }

    pub fn is_lobby(&self) -> bool {
        self.phase == Phase::Lobby
    }

    /// Runs the show for `dt` seconds. `activity` loses the beats that were acted out.
    pub fn advance(&mut self, dt: f32, bout: Bout, activity: [&mut Activity; 2]) {
        let dt = dt.clamp(0.0, LONGEST_STEP);
        self.time += dt;
        self.corners = bout.corners;
        self.deliberating = bout.ruling == Ruling::Deliberating;
        self.age(dt);
        let mut step = dt;
        if self.freeze > 0.0 {
            self.freeze -= dt;
            step = 0.0;
        } else if self.kicked() {
            step *= 0.55;
        }
        self.since += step;
        if let Some(act) = &mut self.act {
            act.t += step;
        }
        match self.phase {
            Phase::Lobby => {
                self.pose_off();
                self.clown(dt);
            }
            Phase::Entering => self.enter(bout),
            Phase::Fighting => self.spar(step, bout, activity),
            Phase::Judgement(winner) => self.judge(winner),
            Phase::Finale(winner) => self.finish(winner),
            Phase::Spared | Phase::NoContest => self.settle(),
        }
        self.trail(dt);
        self.stretch(dt);
    }

    /// The loser has just been kicked.
    fn kicked(&self) -> bool {
        matches!(self.phase, Phase::Finale(_)) && (KICK..KICK + 0.12).contains(&self.since)
    }

    /// Whitens the whole picture, at most twice a second: faster flicker can harm people.
    fn blind(&mut self, flash: f32, impact: f32) {
        if self.time >= self.calm {
            self.calm = self.time + 0.5;
            self.flash = flash;
            self.impact = impact;
        }
    }

    fn ring(&mut self, x: f32, lift: f32, flat: bool, reach: f32) {
        self.rings.push(Ring { x, lift, flat, reach, age: 0.0 });
    }

    fn shout(&mut self, word: Word, x: f32, lift: f32, life: f32) {
        self.shouts.push(Shout { word, x, lift, age: 0.0, life });
    }

    /// A heavy blow at a point: lines rush towards it, the air rings, and it makes a word.
    fn boom(&mut self, x: f32, lift: f32, reach: f32) {
        const WORDS: [&str; 6] = ["BOOM!", "WHAM!", "KRAK!", "SLAM!", "BAM!", "THWACK!"];
        self.focus = Some(Focus { x, lift, left: 1.0 });
        self.ring(x, lift, false, reach);
        let word = Word::Latin(WORDS[(self.chance() * 5.99) as usize]);
        // Offset beside target's overhead damage numbers.
        let aside = if x < 0.0 { 78.0 } else { -78.0 };
        self.shout(word, x + aside, (lift + 26.0).min(96.0), 0.6);
    }

    /// Cracks floor on impact or power charge.
    fn crater(&mut self, x: f32) {
        self.ring(x, 0.0, true, 90.0);
        self.cracks.retain(|crack| (crack.x - x).abs() > 20.0);
        self.cracks.push(Crack { x, age: 0.0 });
        for _ in 0..10 {
            self.rock(x, 40.0, 60.0 + 110.0 * self.seed as f32 / u32::MAX as f32);
        }
    }

    fn rock(&mut self, x: f32, around: f32, up: f32) {
        let (aside, seed) = (self.chance() - 0.5, self.chance());
        let vx = aside * 60.0;
        self.motes.push(Mote { x: x + aside * around, lift: 0.0, vx, vy: up, age: 0.0, life: 0.9, kind: MoteKind::Rock, seed });
    }

    /// Power gathers in a fighter: stones rise and the air rumbles.
    fn gather(&mut self, side: usize, great: bool) {
        self.fighters[side].aura = 1.0;
        let x = self.fighters[side].x;
        self.shake = self.shake.max(if great { 2.4 } else { 1.2 });
        let rate = if great { 0.55 } else { 0.25 };
        if self.chance() < rate {
            self.rock(x, 90.0, 40.0 + 60.0 * rate);
        }
        let rumbles = self.shouts.iter().filter(|shout| shout.word == Word::Go).count();
        if rumbles < if great { 6 } else { 3 } && self.chance() < 0.09 {
            let (aside, up) = (self.chance() - 0.5, self.chance());
            let aside = aside * 60.0 + aside.signum() * 26.0;
            self.shout(Word::Go, x + aside, 14.0 + 46.0 * up, 0.7);
        }
        if great && !self.cracks.iter().any(|crack| (crack.x - x).abs() < 20.0) {
            self.crater(x);
        }
    }

    /// Fighters are made of rubber: they stretch in a jump, flatten on landing and smear in a dash.
    fn stretch(&mut self, dt: f32) {
        for fighter in &mut self.fighters {
            let (pose, x, lift) = std::mem::replace(&mut fighter.was, (fighter.pose, fighter.x, fighter.lift));
            let seen = pose != Pose::Gone && fighter.pose != Pose::Gone && dt > 0.0;
            if seen && lift > 3.0 && fighter.lift <= 0.0 {
                fighter.swing = -9.0 - 0.06 * (lift / dt).min(200.0);
            } else if seen && lift <= 0.0 && fighter.lift > 0.0 {
                fighter.swing = 8.0;
            } else if fighter.pose == Pose::Roar && pose != Pose::Roar {
                fighter.swing = -7.0;
            }
            let speed = if seen { (fighter.x - x).abs() / dt } else { 0.0 };
            fighter.smear = ((speed - 380.0) / 700.0).clamp(0.0, 1.0);
            fighter.swing += (-900.0 * fighter.squash - 16.0 * fighter.swing) * dt;
            fighter.squash = (fighter.squash + fighter.swing * dt).clamp(-0.4, 0.4);
        }
    }

    fn age(&mut self, dt: f32) {
        for fx in &mut self.fx {
            fx.age += dt;
        }
        self.fx.retain(|fx| fx.age < fx.life);
        for mote in &mut self.motes {
            mote.age += dt;
            mote.x += mote.vx * dt;
            mote.lift += mote.vy * dt;
            match mote.kind {
                MoteKind::Spark => mote.vy -= 420.0 * dt,
                MoteKind::Rock => mote.vy += (if mote.age > 0.5 { -500.0 } else { -20.0 }) * dt,
                MoteKind::Petal => mote.x += (mote.age * 3.0 + mote.seed * 6.0).sin() * 14.0 * dt,
                MoteKind::Heart | MoteKind::Note => mote.x += (mote.age * 5.0 + mote.seed * 6.0).sin() * 16.0 * dt,
                MoteKind::Juice => mote.vy -= 420.0 * dt,
                MoteKind::Coin => {
                    mote.vy -= 420.0 * dt;
                    if mote.lift < 0.0 && mote.vy < 0.0 {
                        mote.lift = 0.0;
                        mote.vy *= -0.45;
                    }
                }
                MoteKind::Heal => {}
            }
        }
        self.motes.retain(|mote| mote.age < mote.life);
        for number in &mut self.numbers {
            number.age += dt;
        }
        self.numbers.retain(|number| number.age < 1.1);
        for ring in &mut self.rings {
            ring.age += dt;
        }
        self.rings.retain(|ring| ring.age < RING_LIFE);
        for shout in &mut self.shouts {
            shout.age += dt;
        }
        self.shouts.retain(|shout| shout.age < shout.life);
        for crack in &mut self.cracks {
            crack.age += dt;
        }
        self.cracks.retain(|crack| crack.age < CRACK_LIFE);
        for streak in &mut self.streaks {
            streak.age += dt;
        }
        self.streaks.retain(|streak| streak.age < STREAK_LIFE);
        self.focus = self.focus.map(|focus| Focus { left: focus.left - dt * 3.6, ..focus }).filter(|focus| focus.left > 0.0);
        self.shake = (self.shake - dt * 14.0).max(0.0);
        self.flash = (self.flash - dt * 5.0).max(0.0);
        self.impact = (self.impact - dt).max(0.0);
        if let Some((_, left)) = &mut self.technique {
            *left -= dt;
            if *left <= 0.0 {
                self.technique = None;
            }
        }
        for fighter in &mut self.fighters {
            fighter.struck = (fighter.struck - dt * 7.0).max(0.0);
            fighter.aura = (fighter.aura - dt * 3.0).max(0.0);
            let gap = fighter.hp as f32 - fighter.shown_hp;
            fighter.shown_hp += gap * (1.0 - (-dt * 7.0).exp());
            for ghost in &mut fighter.ghosts {
                ghost.age += dt;
            }
            fighter.ghosts.retain(|ghost| ghost.age < 0.22);
        }
    }

    fn go_to(&mut self, phase: Phase) {
        self.phase = phase;
        self.since = 0.0;
        self.act = None;
        self.technique = None;
        self.marked = false;
        if let Phase::Finale(_) = phase {
            self.finish_landed = 0;
            for fighter in &mut self.fighters {
                fighter.gone = false;
            }
        }
    }

    /// Now and then one of them shows off.
    fn pose_off(&mut self) {
        for side in 0..2 {
            self.stand(side);
            let t = (self.time + side as f32 * 3.1) % 6.2;
            self.fighters[side].pose = match t {
                t if t < 4.4 => Pose::Idle,
                t if t < 4.55 => Pose::Raise,
                t if t < 4.8 => Pose::Chop,
                t if t < 5.8 => Pose::Win,
                _ => Pose::Idle,
            };
        }
    }

    fn judge(&mut self, winner: Option<usize>) {
        for side in 0..2 {
            self.stand(side);
            self.fighters[side].pose = Pose::Idle;
        }
        if let Some(winner) = winner {
            self.fighters[1 - winner].pose = Pose::Dazed;
        }
        if self.since >= THUMB && !self.marked {
            self.marked = true;
            self.shake = 7.0;
            self.blind(0.8, 0.0);
            self.shout(Word::Don, 78.0, 96.0, 1.1);
        }
        if self.since >= JUDGED {
            self.go_to(winner.map_or(Phase::Spared, Phase::Finale));
        }
    }

    fn enter(&mut self, bout: Bout) {
        const DROP: f32 = 0.34;
        let since = self.since - FACE_OFF;
        for side in 0..2 {
            let start = [0.0, 0.25][side];
            let fall = ((since - start) / DROP).clamp(0.0, 1.0);
            let waiting = self.waiting_pose(side);
            let fighter = &mut self.fighters[side];
            let was = fighter.lift;
            fighter.x = home(side);
            fighter.left = side == 1;
            fighter.lift = 230.0 * (1.0 - fall * fall);
            fighter.pose = match since - start {
                t if t < DROP => Pose::Leap,
                t if t < DROP + 0.35 => Pose::Land,
                _ => waiting,
            };
            if was > 0.0 && fall >= 1.0 {
                self.burst(Burst::Dust, home(side), 0.0, side == 1, 1.0);
                self.crater(home(side));
                self.shake = 5.0;
            }
        }
        let ruled = !matches!(bout.ruling, Ruling::None | Ruling::Deliberating);
        if since > 1.0 && (ruled || !bout.corners.contains(&Corner::Arriving)) {
            self.go_to(Phase::Fighting);
            self.rest = 0.75;
        }
    }

    fn waiting_pose(&self, side: usize) -> Pose {
        match self.corners[side] {
            Corner::Arriving | Corner::Fighting => Pose::Idle,
            Corner::Waiting => Pose::Land,
            Corner::Done => Pose::Guard,
            Corner::Fallen => Pose::Down,
        }
    }

    fn stand(&mut self, side: usize) {
        let pose = self.waiting_pose(side);
        let sway = (self.time * 1.7 + side as f32 * 2.1).sin();
        let fighter = &mut self.fighters[side];
        fighter.pose = pose;
        fighter.x = home(side) + if pose == Pose::Idle { sway * 4.0 } else { 0.0 };
        fighter.lift = 0.0;
        fighter.left = side == 1;
    }

    fn spar(&mut self, step: f32, bout: Bout, activity: [&mut Activity; 2]) {
        for side in 0..2 {
            let eager = !activity[side].beats.is_empty();
            let urgent = activity[side].beats.iter().any(|beat| matches!(beat, Beat::Technique(_)));
            let fighter = &mut self.fighters[side];
            fighter.gauge = match bout.corners[side] {
                Corner::Fighting => (fighter.gauge + step * if urgent { 4.0 } else if eager { 1.1 } else { 0.36 }).min(1.0),
                Corner::Done => (fighter.gauge + step).min(1.0),
                _ => 0.0,
            };
        }
        if self.act.is_some() {
            self.play();
            return;
        }
        for side in 0..2 {
            self.stand(side);
        }
        match bout.ruling {
            Ruling::Winner(winner) => return self.go_to(Phase::Judgement(Some(winner))),
            Ruling::Tie => return self.go_to(Phase::Judgement(None)),
            Ruling::NoContest => return self.go_to(Phase::NoContest),
            Ruling::None | Ruling::Deliberating => {}
        }
        self.rest -= step;
        if self.rest > 0.0 || bout.corners.iter().any(|c| matches!(c, Corner::Arriving | Corner::Fallen)) {
            return;
        }
        if bout.ruling == Ruling::Deliberating {
            // Nobody writes any more. They keep each other busy until the thumb moves.
            let art = match self.chance() {
                dice if dice < 0.2 => Art::Charge,
                dice if dice < 0.45 => Art::Clash,
                dice if dice < 0.75 => Art::Blitz,
                _ => Art::Struggle,
            };
            self.begin(art, 0, false);
            self.rest = 0.5;
            return;
        }
        let ready = |side: usize| bout.corners[side] == Corner::Fighting && self.fighters[side].gauge >= 1.0;
        let who = match (ready(0), ready(1)) {
            (false, false) => return,
            (true, true) => usize::from(self.chance() < 0.5),
            (_, second) => usize::from(second),
        };
        let beat = activity[who].next();
        self.take_turn(who, beat, bout.corners[1 - who]);
    }

    fn take_turn(&mut self, who: usize, beat: Option<Beat>, enemy: Corner) {
        let dice = self.chance();
        let mut technique = None;
        let art = match beat {
            Some(Beat::Technique(tool)) => {
                // Never the same one twice in a row.
                let count = Art::TECHNIQUES.len();
                let pick = (self.latest + 1 + (dice * (count - 1) as f32) as usize) % count;
                self.latest = pick;
                let (art, suffix) = Art::TECHNIQUES[pick];
                technique = Some(format!("{tool} {suffix}"));
                art
            }
            Some(Beat::Stumble) => Art::Stumble,
            _ if self.fighters[who].hp < WEARY_HP => {
                technique = Some("Second Wind".into());
                Art::Heal
            }
            Some(Beat::Charge) => {
                technique = Some("Focus".into());
                Art::Charge
            }
            Some(Beat::Strike) if self.fighters[who].charged || dice < 0.45 => Art::Combo,
            Some(Beat::Strike) => Art::Cut,
            None if dice < 0.16 && enemy == Corner::Fighting => Art::Clash,
            None if dice < 0.28 && enemy == Corner::Fighting => Art::Blitz,
            None if dice < 0.38 && enemy == Corner::Fighting => Art::Struggle,
            None if dice < 0.5 => Art::Combo,
            None => Art::Cut,
        };
        if let Some(name) = technique {
            self.technique = Some((name, 1.5));
        }
        let guarded = match enemy {
            Corner::Done => true,
            Corner::Fighting => matches!(art, Art::Cut) && self.chance() < 0.3,
            _ => false,
        };
        self.fighters[who].gauge = 0.0;
        self.begin(art, who, guarded);
        self.rest = 0.12 + 0.3 * self.chance();
    }

    fn begin(&mut self, art: Art, who: usize, blocked: bool) {
        let t = if art.is_technique() { -CUT_IN } else { 0.0 };
        self.act = Some(Act { art, who, t, landed: 0, blocked });
        match art {
            Art::Cut | Art::Combo => self.burst(Burst::Dust, home(who), 0.0, who == 1, 0.6),
            Art::Clash | Art::Blitz => {
                self.burst(Burst::Dust, home(0), 0.0, false, 0.6);
                self.burst(Burst::Dust, home(1), 0.0, true, 0.6);
            }
            Art::Heal => {
                let fighter = &mut self.fighters[who];
                let gain = 420.min(MAX_HP - fighter.hp);
                fighter.hp += gain;
                self.number(who, gain.to_string(), NumberKind::Heal);
                for _ in 0..14 {
                    let (x, seed) = (home(who) + (self.chance() - 0.5) * 36.0, self.chance());
                    self.motes.push(Mote {
                        x,
                        lift: seed * 20.0,
                        vx: 0.0,
                        vy: 30.0 + 40.0 * seed,
                        age: 0.0,
                        life: 0.9,
                        kind: MoteKind::Heal,
                        seed,
                    });
                }
            }
            _ => {}
        }
    }

    /// Positions both fighters and applies hits for the active move.
    fn play(&mut self) {
        let Some(act) = &self.act else { return };
        let (art, who, t, blocked) = (act.art, act.who, act.t, act.blocked);
        let moves = art.moves();
        let foe = 1 - who;
        // A technique runs through a guard.
        let blocked = blocked && !art.is_technique();
        self.strike_out(moves, who, t);
        if art == Art::Sever && t < 2.0 {
            // It does not look back.
            self.fighters[who].left = who == 1;
        }
        if art.is_mutual() {
            self.strike_out(moves, foe, t);
        } else if blocked && t > 0.1 {
            self.stand(foe);
            let pushed = moves.blows.iter().filter(|b| t >= b.at).map(|b| 3.0 * (1.0 - (t - b.at) * 3.0).max(0.0));
            let pushed: f32 = pushed.sum();
            self.fighters[foe].pose = Pose::Guard;
            self.fighters[foe].x = home(foe) + side_of(foe) * pushed;
        } else {
            self.stand(foe);
            if !moves.defender.is_empty() && self.corners[foe] != Corner::Fallen {
                self.take_it(moves, foe, t);
            }
        }
        if self.deliberating && art == Art::Charge {
            self.fighters[foe].pose = self.fighters[who].pose;
        }
        for side in 0..2 {
            if self.fighters[side].pose == Pose::Roar {
                self.gather(side, false);
            }
        }
        while let Some(act) = &mut self.act
            && let Some(&blow) = moves.blows.get(act.landed)
            && t >= blow.at
        {
            act.landed += 1;
            self.land(who, art, blow, blocked);
        }
        if t >= moves.length {
            if art == Art::Charge {
                self.fighters[who].charged = true;
            } else if art == Art::Combo {
                self.fighters[who].charged = false;
            }
            self.act = None;
        }
    }

    fn strike_out(&mut self, moves: &Move, who: usize, t: f32) {
        let (pose, go, lift) = at(moves.attacker, t);
        let toward = -side_of(who);
        let target = home(1 - who);
        let front = target - toward * REACH;
        let x = if go <= 1.0 {
            home(who) + (front - home(who)) * go
        } else {
            // Not out of a narrow picture.
            (front + toward * 2.0 * REACH * (go - 1.0)).clamp(-OUTMOST, OUTMOST)
        };
        let fighter = &mut self.fighters[who];
        fighter.pose = pose;
        fighter.x = x;
        fighter.lift = lift;
        fighter.left = (toward < 0.0) != (go > 1.5);
    }

    fn take_it(&mut self, moves: &Move, who: usize, t: f32) {
        let (pose, pushed, lift) = at(moves.defender, t);
        let fighter = &mut self.fighters[who];
        if pose != Pose::Idle {
            fighter.pose = pose;
        }
        fighter.x = home(who) + side_of(who) * pushed;
        fighter.lift = lift;
        fighter.left = who == 1;
    }

    fn land(&mut self, who: usize, art: Art, blow: Blow, blocked: bool) {
        let foe = 1 - who;
        if art == Art::Blitz && !blow.heavy {
            // Vary hit location across ground and air.
            let from = self.streaks.last().map_or((0.0, 34.0), |streak| streak.to);
            let to = ((self.chance() - 0.5) * 260.0, 12.0 + 88.0 * self.chance());
            let side = self.streaks.last().map_or(0, |streak| 1 - streak.side);
            self.streaks.push(Streak { from, to, side, age: 0.0 });
            self.burst(Burst::Spark, to.0, to.1, side == 1, 1.0);
            self.ring(to.0, to.1, false, 26.0);
            self.sparks(to.0, to.1, 8);
            self.shake = self.shake.max(2.5);
            return;
        }
        if art == Art::Struggle {
            let x = self.meeting();
            self.sparks(x, 36.0, if blow.heavy { 40 } else { 10 });
            self.ring(x, 36.0, false, if blow.heavy { 200.0 } else { 34.0 });
            self.shake = self.shake.max(if blow.heavy { 9.0 } else { 3.0 });
            if blow.heavy {
                for (aside, size) in [(0.0, 1.4), (-34.0, 1.0), (34.0, 1.0)] {
                    self.burst(Burst::Fire, x + aside, 0.0, aside < 0.0, size);
                }
                self.focus = Some(Focus { x, lift: 36.0, left: 1.0 });
                self.shout(Word::Latin("KABOOM!"), x, 86.0, 0.9);
                self.crater(x);
                self.blind(1.0, 0.1);
                self.freeze = 0.12;
            }
            return;
        }
        if art == Art::Clash || art == Art::Blitz {
            let x = (self.fighters[0].x + self.fighters[1].x) * 0.5;
            if blow.heavy {
                self.ring(x, 34.0, false, 70.0);
                self.focus = Some(Focus { x, lift: 34.0, left: 0.7 });
            }
            self.burst(Burst::Spark, x, 34.0, false, if blow.heavy { 1.2 } else { 0.8 });
            self.sparks(x, 34.0, if blow.heavy { 18 } else { 9 });
            self.shake = self.shake.max(if blow.heavy { 4.0 } else { 2.0 });
            self.freeze = if blow.heavy { 0.09 } else { 0.05 };
            return;
        }
        let x = self.fighters[foe].x - side_of(foe) * 6.0;
        if blocked {
            self.burst(Burst::Spark, x, 32.0, foe == 0, 0.7);
            self.sparks(x, 32.0, 8);
            self.freeze = 0.05;
            self.hurt(foe, blow.power * 0.12, NumberKind::Blocked);
            return;
        }
        let charged = if self.fighters[who].charged { 1.4 } else { 1.0 };
        let kind = if blow.heavy { NumberKind::Heavy } else { NumberKind::Hit };
        self.hurt(foe, blow.power * charged, kind);
        self.impact_at(x, foe, blow);
        if blow.heavy {
            let lift = self.fighters[foe].lift + 34.0;
            self.boom(x, lift, if art.is_technique() { 80.0 } else { 44.0 });
        }
        if art.is_technique() && blow.heavy {
            self.shake = 9.0;
            self.blind(0.7, 0.09);
            if art != Art::Flurry {
                self.burst(Burst::Dust, x, 0.0, false, 1.3);
                self.crater(x);
            }
        }
    }

    /// Where two rays meet.
    fn meeting(&self) -> f32 {
        let t = self.act.as_ref().map_or(0.0, |act| act.t);
        ((t - 0.8) * 3.4).sin() * 34.0 + (t * 23.0).sin() * 3.0
    }

    fn impact_at(&mut self, x: f32, foe: usize, blow: Blow) {
        let middle = self.fighters[foe].lift + 34.0;
        let lift = if matches!(blow.burst, Burst::Bolt | Burst::Dust) { 0.0 } else { middle };
        self.burst(blow.burst, x, lift, foe == 0, if blow.heavy { 1.3 } else { 1.0 });
        self.sparks(x, middle, if blow.heavy { 22 } else { 8 });
        self.fighters[foe].struck = 1.0;
        self.shake = self.shake.max(if blow.heavy { 6.0 } else { 2.5 });
        self.freeze = if blow.heavy { 0.12 } else { 0.06 };
    }

    fn hurt(&mut self, foe: usize, power: f32, kind: NumberKind) {
        let spread = 0.8 + 0.4 * self.chance();
        let hp = &mut self.fighters[foe].hp;
        let wound = ((power * 130.0 * spread) as i32).max(1);
        let wound = wound.min((*hp - LAST_HP) / 3).max(0);
        *hp -= wound;
        self.number(foe, wound.to_string(), kind);
    }

    fn number(&mut self, side: usize, text: String, kind: NumberKind) {
        let (x, lift) = (self.fighters[side].x, (self.fighters[side].lift + 62.0).min(90.0));
        // Side by side and in two rows, so the numbers of a combo stay readable.
        const PLACES: [(f32, f32); 5] = [(0.0, 0.0), (40.0, 0.0), (-40.0, 0.0), (20.0, 17.0), (-20.0, 17.0)];
        self.place = if self.numbers.is_empty() { 0 } else { (self.place + 1) % PLACES.len() };
        let (aside, up) = PLACES[self.place];
        self.numbers.push(Number { text, x: x + aside, lift: lift + up, age: 0.0, kind });
    }

    fn burst(&mut self, burst: Burst, x: f32, lift: f32, flip: bool, size: f32) {
        let life = match burst {
            Burst::Slash => 0.26,
            Burst::Spark => 0.28,
            Burst::Bolt => 0.42,
            Burst::Fire => 0.6,
            Burst::Dust => 0.5,
        };
        self.fx.push(Fx { burst, x, lift, flip, size, age: 0.0, life });
    }

    fn sparks(&mut self, x: f32, lift: f32, count: usize) {
        for _ in 0..count {
            let angle = self.chance() * std::f32::consts::TAU;
            let speed = 50.0 + 130.0 * self.chance();
            let (life, seed) = (0.25 + 0.35 * self.chance(), self.chance());
            let (vx, vy) = (angle.cos() * speed, angle.sin().abs() * speed);
            self.motes.push(Mote { x, lift, vx, vy, age: 0.0, life, kind: MoteKind::Spark, seed });
        }
    }

    fn finish(&mut self, winner: usize) {
        let loser = 1 - winner;
        let t = self.since;
        self.strike_out(&FINISH, winner, t);
        if (LAST_CUT.0..LAST_CUT.2).contains(&t) {
            self.fighters[winner].left = winner == 1;
        }
        if (1.15..2.05).contains(&t) {
            self.gather(winner, true);
        } else if t < KICK && t > 2.05 {
            self.fighters[winner].aura = 0.6;
        }
        // Return to center for victory cheer.
        let back = ramp(t, SPLASH + 0.5, VICTORY - 0.3);
        if back > 0.0 {
            let champion = &mut self.fighters[winner];
            champion.x *= 1.0 - back;
            if back < 1.0 {
                champion.pose = Pose::Walk;
            }
        }
        if t < KICK {
            self.take_it(&FINISH, loser, t);
        } else {
            let from = home(loser);
            let up = ramp(t, KICK, STAR.0);
            let down = ramp(t, FALL, SPLASH);
            let fighter = &mut self.fighters[loser];
            fighter.pose = if up >= 1.0 && down <= 0.0 { Pose::Gone } else { Pose::Thrown };
            fighter.x = if down > 0.0 { 0.0 } else { from * (1.0 + 0.6 * up) };
            fighter.lift = if down > 0.0 { SKY - (SKY + PIT_DEPTH) * down } else { SKY * up };
            // Flies backwards towards the middle.
            fighter.left = loser == 0;
            fighter.gone = t >= SPLASH;
        }
        while let Some(&blow) = FINISH.blows.get(self.finish_landed)
            && t >= blow.at
        {
            self.finish_landed += 1;
            let left = FINISH.blows.len() - self.finish_landed;
            let hp = self.fighters[loser].hp;
            let wound = if left == 0 { hp } else { (hp / (left as i32 + 1)).max(1).min(hp - left as i32) };
            self.fighters[loser].hp = hp - wound;
            self.number(loser, wound.to_string(), NumberKind::Heavy);
            let x = self.fighters[loser].x;
            self.impact_at(x, loser, blow);
            if blow.heavy {
                self.boom(x, 34.0, 70.0);
            }
            if left == 0 {
                self.freeze = 0.34;
                self.blind(0.0, 0.16);
                self.shake = 9.0;
                self.crater(x);
            } else if blow.at == LAST_CUT.1 {
                self.shake = 9.0;
                self.blind(0.8, 0.0);
            }
        }
        if t >= SPLASH && !self.marked {
            self.marked = true;
            self.shake = 9.0;
            self.blind(0.6, 0.0);
            self.ring(0.0, -PIT_DEPTH + 12.0, true, 150.0);
            self.shout(Word::Don, -104.0, 8.0, 1.2);
            self.shout(Word::Don, 104.0, -4.0, 1.2);
            self.burst(Burst::Dust, 0.0, -PIT_DEPTH, false, 1.8);
            self.sparks(0.0, -PIT_DEPTH + 10.0, 24);
        }
        if (SPLASH..FED).contains(&t) {
            self.shake = self.shake.max(1.6);
            if self.fx.iter().filter(|fx| fx.burst == Burst::Dust).count() < 5 {
                let x = (self.chance() - 0.5) * 54.0;
                let lift = -PIT_DEPTH - 6.0 + self.chance() * 18.0;
                let flip = self.chance() < 0.5;
                self.burst(Burst::Dust, x, lift, flip, 1.2);
            }
        }
        if t >= VICTORY {
            self.petals();
        }
    }

    fn petals(&mut self) {
        if self.motes.len() < 70 && self.chance() < 0.5 {
            let (x, seed) = ((self.chance() - 0.5) * 620.0, self.chance());
            self.motes.push(Mote {
                x,
                lift: 170.0,
                vx: -10.0 + 20.0 * seed,
                vy: -34.0 - 22.0 * seed,
                age: 0.0,
                life: 5.0,
                kind: MoteKind::Petal,
                seed,
            });
        }
    }

    fn settle(&mut self) {
        for side in 0..2 {
            self.stand(side);
            if self.phase == Phase::Spared {
                self.fighters[side].pose = if self.since > 0.8 { Pose::Win } else { Pose::Idle };
            } else if self.fighters[side].pose == Pose::Guard {
                self.fighters[side].pose = Pose::Idle;
            }
        }
        if self.phase == Phase::Spared && self.since > 0.8 {
            self.petals();
        }
    }

    fn trail(&mut self, dt: f32) {
        for fighter in &mut self.fighters {
            // An after-image stays where a fighter vanished.
            let (pose, x, lift) = fighter.was;
            if fighter.pose == Pose::Gone && pose != Pose::Gone {
                fighter.ghosts.push(Ghost { pose, x, lift, left: fighter.left, age: 0.0 });
            }
        }
        self.ghost_wait -= dt;
        if self.ghost_wait > 0.0 {
            return;
        }
        self.ghost_wait = 0.035;
        for fighter in &mut self.fighters {
            if !fighter.gone && matches!(fighter.pose, Pose::Dash | Pose::Leap | Pose::Thrown) {
                let Fighter { pose, x, lift, left, .. } = *fighter;
                fighter.ghosts.push(Ghost { pose, x, lift, left, age: 0.0 });
            }
        }
    }

    /// The lettering across the picture and how long it has been there.
    pub fn banner(&self) -> Option<(Banner, f32)> {
        let since = self.since;
        let within = |banner, from: f32, to: f32| (from..to).contains(&since).then_some((banner, since - from));
        match self.phase {
            Phase::Lobby => within(Banner::Versus, 0.0, f32::INFINITY),
            Phase::Entering => within(Banner::Versus, 0.35, FACE_OFF),
            Phase::Judgement(_) => None,
            Phase::Fighting => within(Banner::Fight, 0.0, 0.8),
            Phase::Finale(_) => within(Banner::Finish, 0.1, 1.15)
                .or_else(|| within(Banner::Pit, SPLASH, FED))
                .or_else(|| within(Banner::Victory, VICTORY, f32::INFINITY)),
            Phase::Spared => within(Banner::Spared, 0.8, f32::INFINITY),
            Phase::NoContest => within(Banner::NoContest, 0.2, f32::INFINITY),
        }
    }

    /// Active move title in top banner.
    pub fn technique(&self) -> Option<&str> {
        self.technique.as_ref().map(|(name, _)| name.as_str())
    }

    pub fn thumb(&self) -> Thumb {
        match self.phase {
            Phase::Judgement(Some(_)) if self.since > THUMB => Thumb::Down,
            Phase::Judgement(None) if self.since > THUMB => Thumb::Up,
            Phase::Judgement(_) => Thumb::Sideways,
            Phase::Finale(_) => Thumb::Down,
            Phase::Spared => Thumb::Up,
            Phase::Fighting if self.deliberating => Thumb::Sideways,
            Phase::Lobby => self.whim(),
            _ => Thumb::Calm,
        }
    }

    /// How dark the stage gets behind the great moves and the last fight, 0 to 1.
    pub fn gloom(&self) -> f32 {
        let great = |art: Art| art.is_technique() || matches!(art, Art::Blitz | Art::Struggle);
        let technique = self.act.as_ref().filter(|act| great(act.art));
        let gloom = match self.phase {
            Phase::Finale(_) => ramp(self.since, 0.4, 0.9) - ramp(self.since, FED, FED + 0.5),
            _ => technique.map_or(0.0, |act| {
                ramp(act.t, -CUT_IN, 0.0) - ramp(act.t, act.art.moves().length - 0.5, act.art.moves().length)
            }),
        };
        0.5 * gloom
    }

    fn technique_time(&self) -> Option<(Art, usize, f32)> {
        self.act.as_ref().filter(|_| self.phase == Phase::Fighting).map(|act| (act.art, act.who, act.t))
    }

    /// Active energy orbs and beams.
    pub fn rays(&self) -> Vec<Ray> {
        let Some((art, who, t)) = self.technique_time() else { return Vec::new() };
        let (sides, ends): (&[usize], f32) = match art {
            Art::Beam => (&[0, 1][who..=who], RAY.1),
            Art::Struggle => (&[0, 1], STRUGGLE_ENDS),
            _ => return Vec::new(),
        };
        if !(0.0..ends).contains(&t) {
            return Vec::new();
        }
        let ray = |&side: &usize| {
            let toward = -side_of(side);
            let from = (self.fighters[side].x + toward * 40.0, 35.0);
            if t < RAY.0 {
                return Ray { side, from: (self.fighters[side].x + toward * 30.0, from.1), to: 0.0, power: ramp(t, 0.0, RAY.0) }.ball();
            }
            let far = if art == Art::Struggle { self.meeting() } else { toward * 330.0 };
            let to = from.0 + (far - from.0) * ramp(t, RAY.0, RAY.0 + 0.09);
            Ray { side, from, to, power: 1.0 - ramp(t, ends - 0.12, ends) }
        };
        sides.iter().map(ray).collect()
    }

    /// A cut has gone through the picture: 0 while its line flies across, then how far the halves
    /// have slid apart.
    pub fn split(&self) -> Option<f32> {
        let (t, (cut, split, whole)) = match self.phase {
            Phase::Finale(_) => (self.since, LAST_CUT),
            _ => match self.technique_time()? {
                (Art::Sever, _, t) => (t, CUT_THROUGH),
                _ => return None,
            },
        };
        let open = ramp(t, split, split + 0.06) - ramp(t, whole - 0.14, whole);
        ((cut..cut + 0.16).contains(&t) || (split..whole).contains(&t)).then_some(open)
    }

    /// The world holds its breath between a cut and what comes of it.
    pub fn is_silent(&self) -> bool {
        match (self.phase, self.technique_time()) {
            (Phase::Finale(_), _) => (3.70..LAST_CUT.1).contains(&self.since),
            (_, Some((Art::Sever, _, t))) => (0.3..CUT_THROUGH.1).contains(&t),
            _ => false,
        }
    }

    /// The stage gives way to rushing lines: whose they are, and whether they rise.
    pub fn rush(&self) -> Option<(usize, bool)> {
        match (self.phase, self.technique_time()?) {
            (_, (Art::Flurry, who, t)) if (0.62..1.5).contains(&t) => Some((who, false)),
            (_, (Art::Beam, who, t)) if (RAY.0..RAY.1).contains(&t) => Some((who, false)),
            (_, (Art::Rave, who, t)) if (0.78..2.0).contains(&t) => Some((who, true)),
            _ => None,
        }
    }

    /// What the camera is close to.
    pub fn close(&self) -> Option<(f32, f32)> {
        match self.phase {
            Phase::Finale(winner) => {
                let [a, b] = &self.fighters;
                let near = (2.12..2.90).contains(&self.since) || (4.10..LAST_CUT.1).contains(&self.since);
                near.then_some(if self.since < 3.0 { ((a.x + b.x) * 0.5, 34.0) } else { (self.fighters[winner].x, 34.0) })
            }
            _ => None,
        }
    }

    /// Position and twinkle progress (`0..=1`) of the star the loser becomes.
    pub fn star(&self) -> Option<(f32, f32)> {
        let Phase::Finale(winner) = self.phase else { return self.launched() };
        let way = (self.since - STAR.0) / (STAR.1 - STAR.0);
        (0.0..1.0).contains(&way).then_some((home(1 - winner) * 1.6, way))
    }

    /// Whose spirit towers behind it.
    pub fn spirit(&self) -> Option<usize> {
        match (self.phase, self.technique_time()) {
            (Phase::Finale(winner), _) => (1.95..2.12).contains(&self.since).then_some(winner),
            (_, Some((art, who, _))) if art.is_technique() && self.fighters[who].pose == Pose::Roar => Some(who),
            _ => None,
        }
    }

    /// Pre-fight face-off progress (`0..=1`).
    pub fn face_off(&self) -> Option<f32> {
        (self.phase == Phase::Entering && self.since < FACE_OFF).then_some(self.since / FACE_OFF)
    }

    /// The judge close up: seconds since it came into the picture and until it leaves, and whether
    /// the thumb has turned.
    pub fn close_up(&self) -> Option<(f32, f32, bool)> {
        matches!(self.phase, Phase::Judgement(_)).then_some((self.since, JUDGED - self.since, self.since > THUMB))
    }

    /// The side whose face fills the picture before a technique, and how far that has come.
    pub fn cut_in(&self) -> Option<(usize, f32)> {
        let (side, way) = match (&self.act, self.phase) {
            (_, Phase::Finale(winner)) => (winner, (self.since - 1.15) / 0.85),
            (Some(act), _) if act.art.is_technique() => (act.who, (act.t + CUT_IN) / (CUT_IN + 0.5)),
            _ => return None,
        };
        (0.0..1.0).contains(&way).then_some((side, way))
    }

    /// Pit beast states.
    pub fn feast(&self) -> Feast {
        match self.phase {
            Phase::Finale(_) => match self.since {
                t if t < 3.6 => Feast::Prowling,
                t if t < FALL => Feast::Watching,
                t if t < SPLASH => Feast::Pouncing((t - FALL) / (SPLASH - FALL)),
                t if t < FED => Feast::Eating,
                _ => Feast::Fed,
            },
            _ => self.snack().unwrap_or(Feast::Prowling),
        }
    }

    /// Snaps to round end frame when motion is off.
    pub fn still(&mut self, bout: Bout) {
        let mut idle = [Activity::default(), Activity::default()];
        self.corners = bout.corners;
        self.deliberating = bout.ruling == Ruling::Deliberating;
        let phase = match bout.ruling {
            Ruling::Winner(winner) => Phase::Finale(winner),
            Ruling::Tie => Phase::Spared,
            Ruling::NoContest => Phase::NoContest,
            Ruling::None | Ruling::Deliberating if self.phase == Phase::Lobby => Phase::Lobby,
            Ruling::None | Ruling::Deliberating => Phase::Fighting,
        };
        if self.phase != phase {
            self.go_to(phase);
            self.since = 100.0;
            if let Phase::Finale(winner) = phase {
                self.finish_landed = FINISH.blows.len();
                self.marked = true;
                self.fighters[1 - winner].hp = 0;
            }
        }
        let [a, b] = &mut idle;
        match phase {
            Phase::Finale(winner) => self.finish(winner),
            Phase::Fighting => {
                self.rest = 1.0;
                self.act = None;
                self.spar(0.0, bout, [a, b]);
            }
            _ => self.settle(),
        }
        self.numbers.clear();
        self.time = 0.0;
        self.fx.clear();
        self.motes.clear();
        self.rings.clear();
        self.shouts.clear();
        self.cracks.clear();
        self.streaks.clear();
        self.focus = None;
        self.technique = None;
        self.antics = Antics::default();
        (self.shake, self.flash, self.impact) = (0.0, 0.0, 0.0);
        for fighter in &mut self.fighters {
            fighter.shown_hp = fighter.hp as f32;
            fighter.ghosts.clear();
            (fighter.squash, fighter.smear, fighter.swing) = (0.0, 0.0, 0.0);
        }
    }

    /// Plays the end once more.
    pub fn replay(&mut self) {
        if let Phase::Finale(winner) = self.phase {
            self.fighters[1 - winner].hp = MAX_HP / 3;
            self.go_to(Phase::Finale(winner));
        }
    }

    /// The end has been shown.
    pub fn is_over(&self) -> bool {
        match self.phase {
            Phase::Finale(_) => self.since >= VICTORY,
            Phase::Spared | Phase::NoContest => true,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Feast {
    Prowling,
    Watching,
    Pouncing(f32),
    Eating,
    Fed,
    /// Someone pets this one.
    Petted(usize),
}

/// Outward X direction (-1 left, +1 right).
fn side_of(side: usize) -> f32 {
    [-1.0, 1.0][side]
}

fn ramp(t: f32, from: f32, to: f32) -> f32 {
    ((t - from) / (to - from)).clamp(0.0, 1.0)
}

fn at(keys: &[Key], t: f32) -> (Pose, f32, f32) {
    let next = keys.partition_point(|key| key.at <= t);
    let Some(key) = keys.get(next.max(1) - 1) else { return (Pose::Idle, 0.0, 0.0) };
    let Some(to) = keys.get(next.max(1)) else { return (key.pose, key.go, key.high) };
    let way = ramp(t, key.at, to.at);
    // Off the mark at once, then braking.
    let eased = way * (2.0 - way);
    let lift = key.high + (to.high - key.high) * eased + 4.0 * key.arc * way * (1.0 - way);
    (key.pose, key.go + (to.go - key.go) * eased, lift)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: f32 = 1.0 / 60.0;

    fn bout(ruling: Ruling) -> Bout {
        Bout { corners: [Corner::Fighting; 2], ruling }
    }

    fn run(fight: &mut Fight, seconds: f32, bout: Bout, mut each: impl FnMut(&Fight, &mut [Activity; 2])) {
        let mut activity = [Activity::default(), Activity::default()];
        for _ in 0..(seconds / STEP) as usize {
            each(fight, &mut activity);
            fight.advance(STEP, bout, activity.each_mut());
        }
    }

    #[test]
    fn moves_run_in_order_and_end_after_their_last_blow() {
        let others = [Art::Cut, Art::Combo, Art::Clash, Art::Blitz, Art::Struggle, Art::Charge, Art::Stumble];
        let all = Art::TECHNIQUES.iter().map(|(art, _)| *art).chain(others).map(Art::moves);
        for moves in all.chain([&FINISH]) {
            for keys in [moves.attacker, moves.defender] {
                assert!(keys.windows(2).all(|pair| pair[0].at < pair[1].at));
                assert!(keys.first().is_none_or(|key| key.at == 0.0));
                assert!(keys.last().is_none_or(|key| key.at < moves.length));
            }
            assert!(moves.blows.windows(2).all(|pair| pair[0].at < pair[1].at));
            assert!(moves.blows.last().is_none_or(|blow| blow.at < moves.length));
        }
    }

    #[test]
    fn a_long_fight_goes_on_until_the_judge_rules() {
        let mut fight = Fight::new(3);
        let (mut lowest, mut techniques, mut tick) = (MAX_HP, 0, 0_u32);
        let mut last = None;
        run(&mut fight, 600.0, bout(Ruling::None), |fight, [a, b]| {
            tick += 1;
            if tick % 7 == 0 {
                a.wrote(60);
            }
            if tick % 400 == 0 {
                b.used_tool(&tick.to_string(), "Bash");
            }
            lowest = lowest.min(fight.fighters[0].hp).min(fight.fighters[1].hp);
            if fight.technique() != last.as_deref() {
                techniques += usize::from(fight.technique().is_some_and(|name| name.starts_with("Bash")));
                last = fight.technique().map(str::to_owned);
            }
            assert!(fight.winner().is_none());
            assert!(fight.fighters.iter().all(|fighter| fighter.x.abs() < 200.0 && fighter.lift >= 0.0));
        });
        assert!((LAST_HP..MAX_HP / 2).contains(&lowest), "{lowest}");
        assert!(techniques > 20, "tool calls are acted out: {techniques}");
    }

    /// Three flashes a second are the limit for people with photosensitive epilepsy.
    #[test]
    fn the_picture_flashes_at_most_twice_a_second() {
        let mut fight = Fight::new(11);
        let (mut flashes, mut before, mut tick) = (Vec::new(), (0.0, 0.0), 0_u32);
        for (seconds, ruling) in [(300.0, Ruling::None), (300.0, Ruling::Deliberating), (20.0, Ruling::Winner(1))] {
            run(&mut fight, seconds, bout(ruling), |fight, [a, b]| {
                tick += 1;
                if tick % 60 == 0 && ruling == Ruling::None {
                    a.used_tool(&tick.to_string(), "Bash");
                    b.used_tool(&tick.to_string(), "Read");
                }
                if fight.flash > before.0 || fight.impact > before.1 {
                    flashes.push(fight.time);
                }
                before = (fight.flash, fight.impact);
            });
        }
        assert!(flashes.len() > 50, "{}", flashes.len());
        assert!(flashes.windows(2).all(|pair| pair[1] - pair[0] >= 0.49), "{flashes:?}");
    }

    #[test]
    fn the_verdict_throws_the_loser_to_the_beasts() {
        for winner in 0..2 {
            let mut fight = Fight::new(5);
            run(&mut fight, 8.0, bout(Ruling::None), |_, _| {});
            let mut banners = Vec::new();
            let ruling = Ruling::Winner(winner);
            assert!(fight.in_suspense(ruling) && !fight.in_suspense(Ruling::NoContest));
            run(&mut fight, 17.0, bout(ruling), |fight, _| {
                assert!(fight.winner().is_none() || !fight.in_suspense(ruling));
                if let Some((banner, _)) = fight.banner()
                    && banners.last() != Some(&banner)
                {
                    banners.push(banner);
                }
            });
            assert_eq!(banners, [Banner::Finish, Banner::Pit, Banner::Victory]);
            assert_eq!(fight.winner(), Some(winner));
            assert!(fight.is_over());
            let [champion, loser] = [&fight.fighters[winner], &fight.fighters[1 - winner]];
            assert_eq!((loser.hp, loser.gone), (0, true));
            assert!(champion.pose == Pose::Win && champion.hp > 0 && !champion.gone);
            fight.replay();
            assert!(!fight.is_over() && !fight.fighters[1 - winner].gone);
        }
    }

    #[test]
    fn a_tie_or_a_failed_agent_feeds_nobody() {
        for (corners, ruling, banner) in [
            ([Corner::Done; 2], Ruling::Tie, Banner::Spared),
            ([Corner::Fallen, Corner::Fighting], Ruling::NoContest, Banner::NoContest),
        ] {
            let mut fight = Fight::new(9);
            run(&mut fight, 5.0, Bout { corners, ruling: Ruling::None }, |_, _| {});
            run(&mut fight, 6.0, Bout { corners, ruling }, |_, _| {});
            assert_eq!(fight.banner().map(|(banner, _)| banner), Some(banner));
            assert!(fight.is_over() && fight.winner().is_none());
            assert!(fight.fighters.iter().all(|fighter| !fighter.gone && fighter.hp > 0));
        }
    }

    #[test]
    fn without_motion_the_picture_shows_the_outcome_at_once() {
        let mut fight = Fight::new(1);
        fight.still(bout(Ruling::None));
        assert!(fight.banner().is_none() && fight.fighters[0].pose == Pose::Idle);
        fight.still(bout(Ruling::Winner(0)));
        assert!(fight.is_over() && fight.fighters[1].gone && fight.fighters[0].pose == Pose::Win);
        assert!(!fight.in_suspense(Ruling::Winner(0)));
        assert!(fight.fx.is_empty() && fight.motes.is_empty() && fight.shake == 0.0);
    }

    #[test]
    fn a_stream_becomes_a_bounded_queue_of_moves() {
        let mut activity = Activity::default();
        activity.wrote(STRIKE_CHARS * 2 + 10);
        assert_eq!(activity.beats, [Beat::Strike, Beat::Strike]);
        activity.used_tool("1", "Read");
        activity.used_tool("1", "Read");
        assert_eq!(activity.beats.len(), 3, "updates of one call are one move");
        activity.wrote(STRIKE_CHARS * 100);
        activity.used_tool("2", "Bash");
        assert_eq!(activity.beats.len(), MOST_BEATS);
        assert_eq!(activity.beats.back(), Some(&Beat::Technique("Bash".into())));
        assert_eq!(activity.doing, Some(Doing::Tool("Bash".into())));
    }
}
