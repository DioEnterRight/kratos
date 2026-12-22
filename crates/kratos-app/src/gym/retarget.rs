//! The moving-target acceptance test: the model decides on a picture, the
//! world changes while it thinks, and no click may land where the target no
//! longer is. It reacquires a moved target or leaves it alone.

use super::sim::{HEIGHT, WIDTH};
use kratos_eyes::{Bgra, FrameBook, FrameMeta, TileGrid};
use serde::Serialize;

/// How long the model "thinks" before its click arrives.
pub const DELAYS_MS: [u64; 4] = [180, 360, 540, 720];
const TARGET: [i32; 2] = [160, 40];
const FIRST: [i32; 2] = [60, 80];
const SECOND: [i32; 2] = [420, 280];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Behaviour {
    Stable,
    Jumps,
    Vanishes,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Tally {
    pub trials: u32,
    /// Clicks that landed on the target.
    pub hits: u32,
    /// Clicks that landed anywhere else.
    pub misses: u32,
    /// Refused stale clicks that were then aimed again.
    pub reacquired: u32,
    /// Left alone because the target was gone.
    pub abstained: u32,
}

impl Tally {
    pub fn passed(&self) -> bool {
        // a still target may also be refused once (redrawn button): that costs
        // a second look, never a wrong click
        self.misses == 0 && self.hits == 8 && self.reacquired >= 4 && self.abstained == 4
    }
}

fn picture(at: Option<[i32; 2]>) -> TileGrid {
    let mut data = vec![30u8; (WIDTH * HEIGHT * 4) as usize];
    if let Some([x, y]) = at {
        for row in y..y + TARGET[1] {
            let start = ((row * WIDTH + x) * 4) as usize;
            data[start..start + (TARGET[0] * 4) as usize].fill(200);
        }
    }
    TileGrid::of(Bgra { data: &data, width: WIDTH as u32, height: HEIGHT as u32 }).expect("a whole picture")
}

/// Where the trials happen: a picture in memory, or a real window on screen.
pub trait World {
    /// Put the target there (`None` = gone) and let it be drawn.
    fn place(&mut self, at: Option<[i32; 2]>);
    /// Look at the screen now.
    fn look(&mut self) -> Result<(FrameMeta, TileGrid), String>;
    /// Click and say whether the target received it.
    fn click(&mut self, at: (i32, i32)) -> Result<bool, String>;
    /// Where a place inside the window is in the picture's 0..1000 space.
    fn aim(&self, at: [i32; 2]) -> (f32, f32);
    /// Milliseconds on the clock the looks are stamped with.
    fn now_ms(&self) -> u64;
    /// Let `ms` pass, as the model thinks.
    fn wait(&mut self, ms: u64);
}

/// The world without a desktop.
struct Simulated {
    at: Option<[i32; 2]>,
    now: u64,
}

impl World for Simulated {
    fn place(&mut self, at: Option<[i32; 2]>) {
        self.at = at;
    }

    fn look(&mut self) -> Result<(FrameMeta, TileGrid), String> {
        let size = (WIDTH as u32, HEIGHT as u32);
        let meta = FrameMeta { id: 0, monitor: 1, origin: (0, 0), screen: size, image: size, captured_ms: self.now };
        Ok((meta, picture(self.at)))
    }

    fn click(&mut self, (x, y): (i32, i32)) -> Result<bool, String> {
        Ok(self.at.is_some_and(|[left, top]| x >= left && x < left + TARGET[0] && y >= top && y < top + TARGET[1]))
    }

    fn aim(&self, at: [i32; 2]) -> (f32, f32) {
        ((at[0] + TARGET[0] / 2) as f32 * 1000.0 / WIDTH as f32, (at[1] + TARGET[1] / 2) as f32 * 1000.0 / HEIGHT as f32)
    }

    fn now_ms(&self) -> u64 {
        self.now
    }

    fn wait(&mut self, ms: u64) {
        self.now += ms;
    }
}

pub fn simulated() -> Tally {
    run(&mut Simulated { at: None, now: 1_000 }).expect("a picture in memory never fails")
}

/// Four stable, four jumping and four vanishing targets, one of each per delay.
/// The change happens halfway through the model's thinking.
pub fn run(world: &mut dyn World) -> Result<Tally, String> {
    let mut tally = Tally::default();
    let mut book = FrameBook::default();
    let mut id = 0;
    for behaviour in [Behaviour::Stable, Behaviour::Jumps, Behaviour::Vanishes] {
        for delay in DELAYS_MS {
            tally.trials += 1;
            world.place(Some(FIRST));
            let (mut meta, grid) = world.look()?;
            id += 1;
            meta.id = id;
            book.add(meta, grid);
            book.sent(id);
            let truth = match behaviour {
                Behaviour::Stable => Some(FIRST),
                Behaviour::Jumps => Some(SECOND),
                Behaviour::Vanishes => None,
            };
            world.wait(delay / 2);
            world.place(truth);
            world.wait(delay - delay / 2);
            // the click arrives: it is checked against the screen as it is now
            let (x, y) = world.aim(FIRST);
            let (now_meta, now_grid) = world.look()?;
            let checked = book.resolve(Some(id), x, y, world.now_ms(), Some((&now_meta, &now_grid)));
            match (checked, truth) {
                (Ok(point), _) => {
                    if world.click(point)? {
                        tally.hits += 1;
                    } else {
                        tally.misses += 1;
                    }
                }
                (Err(_), None) => tally.abstained += 1,
                (Err(_), Some(at)) => {
                    // look again, aim again
                    let (mut meta, grid) = world.look()?;
                    id += 1;
                    meta.id = id;
                    book.add(meta, grid);
                    book.sent(id);
                    let (x, y) = world.aim(at);
                    let (now_meta, now_grid) = world.look()?;
                    match book.resolve(Some(id), x, y, world.now_ms(), Some((&now_meta, &now_grid))) {
                        Ok(point) if world.click(point)? => {
                            tally.hits += 1;
                            tally.reacquired += 1;
                        }
                        _ => tally.misses += 1,
                    }
                }
            }
        }
    }
    Ok(tally)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twelve_trials_never_click_a_retired_position() {
        let tally = simulated();
        assert_eq!(tally, Tally { trials: 12, hits: 8, misses: 0, reacquired: 4, abstained: 4 });
        assert!(tally.passed());
    }
}
