# steptape

Record the inputs of a fixed-step simulation, replay them, and find the step where it drifts.

A game or simulation that steps at a fixed rate should end in the same state when it gets the same inputs, down to
the last bit. When it doesn't, something read the clock, the network, a thread's timing or an unseeded random
number, and that bug is hard to find by playing. steptape writes each step's input and the state it left to a CSV
file, plays the inputs back, and tells you the first step whose state differs.

```text
$ cargo run --example ball
recorded /tmp/steptape-ball-48213.csv

same rules:
replayed 600 of 600 steps
no drift (worst 0)

bounce reads the clock:
replayed 600 of 600 steps
DRIFT from step 106: 0.00001887977123260498 off (worst 0.3994736671447754)
```

No dependencies, no unsafe code, one file of source.

## Use

Not on crates.io yet; take it from git:

```toml
[dependencies]
steptape = { git = "https://github.com/stsy/steptape" }
```

Implement `Row` for your step's input and for the state you want checked after each step. `Row` is column names,
fields out, fields back in. Write floats with `to_string()`: Rust prints the shortest form that parses back to the
same bits, which is what makes an exact replay possible.

```rust
impl steptape::Row for Thrust {
    const COLUMNS: &'static [&'static str] = &["thrust_x", "thrust_y"];
    fn write(&self, out: &mut Vec<String>) {
        out.extend([self.x, self.y].map(|n| n.to_string()));
    }
    fn read(f: &[&str]) -> Option<Self> {
        Some(Thrust { x: f[0].parse().ok()?, y: f[1].parse().ok()? })
    }
}
```

Implement `Compare` for the state: how far a replayed state is from the recorded one.

```rust
impl steptape::Compare for Ball {
    fn distance(&self, recorded: &Self) -> f64 {
        f64::from((self.x - recorded.x).hypot(self.y - recorded.y))
    }
}
```

Record while the simulation runs:

```rust
// LineWriter puts each step in the file as it is recorded, so a crash keeps them all.
let mut tape = Recorder::new(LineWriter::new(File::create("inputs.csv")?), &ball)?;
loop {
    let input = read_input();
    step(&mut ball, input);
    tape.record(&input, &ball)?;
}
```

Replay later, without a window or a player:

```rust
let mut replay = Replay::new(Tape::parse(&std::fs::read_to_string("inputs.csv")?)?);
let mut ball = *replay.start();
replay.run(|&input| {
    step(&mut ball, input);
    ball
});
println!("{replay}");
assert_eq!(replay.first_drift(), None);
```

If your game loop owns the stepping, drive the replay from it instead: `next_input()` gives the recorded input for
the step and `check(&state)` compares what the step left. `tolerance(0.001)` lets small differences pass when exact
equality is more than you need.

## Catch drift in CI

Check a short recording into your tests and replay it there. Any change that makes the simulation read something
outside its inputs fails the test and names the step.

```rust
#[test]
fn the_recorded_session_replays_exactly() {
    let mut replay = Replay::new(Tape::parse(include_str!("sessions/jump.csv")).unwrap());
    let mut sim = Sim::from(replay.start());
    replay.run(|input| sim.step(input));
    assert_eq!(replay.first_drift(), None, "{replay}");
}
```

## The file

Plain CSV, so it opens in a spreadsheet. These are the first lines `cargo run --example ball` writes:

```text
steptape 1
step,thrust_x,thrust_y,x,y,vx,vy
start,,,0,5,1,0
0,4,60,0.01777778,5.013942,1.0666667,0.83650005
1,4,60,0.036666673,5.0418253,1.1333334,1.6730001
```

The first line names the format and the second the columns: the input's, then the state's. The `start` row is the
state before the first step. When the file is read, the header has to match the `Row` types it is read as, and steps
have to come in order. A last line cut short (the program was killed while writing it) is left out; any other line
that can't be read is an error with its line number.

## What it can't see

steptape compares only the state you record. Something that differs in state you don't write out shows up later, when
it reaches recorded state, or not at all. Record what you would look at when hunting the bug: positions,
velocities, the random seed.

A replay starts from the recorded start state. If your simulation holds more than that (a loaded level, entities
from the network), set that up the same way before replaying, or the difference will show as drift from step 0.
