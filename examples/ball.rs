//! A bouncing ball, recorded to `target/ball.csv` and replayed twice: once with the same rules, and once with a bug
//! that reads the clock when the ball bounces.
//!
//! ```sh
//! cargo run --example ball
//! ```
use std::fs::File;
use std::io::LineWriter;
use std::time::SystemTime;

use steptape::{Recorder, Replay, Row, Tape};

const DT: f32 = 1. / 60.;

/// The input for one step: thrust in m/s².
#[derive(Clone, Copy)]
struct Thrust {
    x: f32,
    y: f32,
}

/// What we check after each step.
#[derive(Clone, Copy)]
struct Ball {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
}

impl Row for Thrust {
    const COLUMNS: &'static [&'static str] = &["thrust_x", "thrust_y"];
    fn write(&self, out: &mut Vec<String>) {
        out.extend([self.x, self.y].map(|n| n.to_string()));
    }
    fn read(f: &[&str]) -> Option<Self> {
        Some(Thrust {
            x: f[0].parse().ok()?,
            y: f[1].parse().ok()?,
        })
    }
}

impl Row for Ball {
    const COLUMNS: &'static [&'static str] = &["x", "y", "vx", "vy"];
    fn write(&self, out: &mut Vec<String>) {
        out.extend([self.x, self.y, self.vx, self.vy].map(|n| n.to_string()));
    }
    fn read(f: &[&str]) -> Option<Self> {
        let n = |i: usize| f[i].parse().ok();
        Some(Ball {
            x: n(0)?,
            y: n(1)?,
            vx: n(2)?,
            vy: n(3)?,
        })
    }
}

/// One fixed step. `bounce` is how much speed the ball keeps when it hits the floor.
fn step(ball: &mut Ball, thrust: Thrust, bounce: impl Fn() -> f32) {
    ball.vx += thrust.x * DT;
    ball.vy += (thrust.y - 9.81) * DT;
    ball.x += ball.vx * DT;
    ball.y += ball.vy * DT;
    if ball.y < 0. {
        ball.y = 0.;
        ball.vy *= -bounce();
    }
}

/// Some input to record: a push sideways now and then, and a hop every two seconds.
fn input(i: u32) -> Thrust {
    Thrust {
        x: if i % 90 < 10 { 4. } else { 0. },
        y: if i % 120 < 6 { 60. } else { 0. },
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // In the build folder: one per checkout, removed by `cargo clean`, never in a shared temp folder.
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/ball.csv");
    // The build folder may be elsewhere (CARGO_TARGET_DIR, a workspace), so make sure this one exists.
    std::fs::create_dir_all(path.parent().unwrap())?;

    // Record ten seconds at 60 steps a second.
    let mut ball = Ball {
        x: 0.,
        y: 5.,
        vx: 1.,
        vy: 0.,
    };
    let mut tape = Recorder::new(LineWriter::new(File::create(&path)?), &ball)?;
    for i in 0..600 {
        step(&mut ball, input(i), || 0.8);
        tape.record(&input(i), &ball)?;
    }
    tape.finish()?;
    println!("recorded target/ball.csv\n");

    // Replay with the same rules: no drift.
    let text = std::fs::read_to_string(&path)?;
    let mut replay = Replay::new(Tape::parse(&text)?);
    let mut ball = *replay.start();
    replay.run(|&thrust| {
        step(&mut ball, thrust, || 0.8);
        ball
    });
    println!("same rules:\n{replay}\n");

    // Replay with a bug: the bounce reads the clock. Nothing differs until the ball first hits the floor.
    let mut replay = Replay::new(Tape::parse(&text)?);
    let mut ball = *replay.start();
    let clock = || {
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos()
    };
    replay.run(|&thrust| {
        step(&mut ball, thrust, || {
            0.8 + (1 + clock() % 100) as f32 * 1e-4
        });
        ball
    });
    println!("bounce reads the clock:\n{replay}");
    Ok(())
}
