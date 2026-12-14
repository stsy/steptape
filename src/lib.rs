//! Record the inputs of a fixed-step simulation, replay them, and find the step where it drifts.
//!
//! A simulation that steps at a fixed rate with the same inputs should end in the same state, to the bit. When it
//! doesn't, something read the clock, the network or an unseeded random number. steptape writes each step's input
//! and the state it left behind to a small CSV file, plays the inputs back, and reports the first step whose state
//! differs from the recording.
#![forbid(unsafe_code)]
//!
//! The file is plain CSV, so it opens in a spreadsheet:
//!
//! ```text
//! steptape 1
//! step,thrust_x,thrust_y,x,y,vx,vy
//! start,,,0,10,1.5,0
//! 0,0,0,0.025,9.997,1.5,-0.16
//! 1,0,1,0.05,9.993,1.5,-0.3
//! ```
//!
//! The first line names the format, the second the columns: the input's, then the state's. The `start` row holds
//! the state before the first step, and each numbered row holds a step's input and the state after it.

use std::io::{self, Write};
use std::marker::PhantomData;

/// The first line of every file. A file that starts with anything else is not read.
pub const VERSION: &str = "steptape 1";

/// A value that is written as a few CSV columns: a step's input, or the state you check after a step.
///
/// Write numbers with `to_string()` and read them with `parse()`. Rust prints a float in the shortest form that
/// parses back to the same bits, so a replay steps with exactly the numbers that were recorded.
///
/// ```
/// struct Thrust {
///     x: f32,
///     y: f32,
/// }
///
/// impl steptape::Row for Thrust {
///     const COLUMNS: &'static [&'static str] = &["thrust_x", "thrust_y"];
///
///     fn write(&self, out: &mut Vec<String>) {
///         out.push(self.x.to_string());
///         out.push(self.y.to_string());
///     }
///
///     fn read(fields: &[&str]) -> Option<Self> {
///         Some(Thrust { x: fields[0].parse().ok()?, y: fields[1].parse().ok()? })
///     }
/// }
/// ```
pub trait Row: Sized {
    /// The column names, in the order `write` pushes them. No commas.
    const COLUMNS: &'static [&'static str];

    /// Pushes one field per column.
    fn write(&self, out: &mut Vec<String>);

    /// Reads the fields `write` pushed (exactly `COLUMNS.len()` of them). `None` if one does not parse.
    fn read(fields: &[&str]) -> Option<Self>;
}

/// The column header: `step`, the input's columns, the state's columns.
fn header<I: Row, S: Row>() -> String {
    let mut columns = vec!["step"];
    columns.extend(I::COLUMNS);
    columns.extend(S::COLUMNS);
    columns.join(",")
}

fn fields<R: Row>(row: &R) -> Vec<String> {
    let mut out = Vec::with_capacity(R::COLUMNS.len());
    row.write(&mut out);
    assert_eq!(
        out.len(),
        R::COLUMNS.len(),
        "Row::write pushed {} fields for {} columns",
        out.len(),
        R::COLUMNS.len()
    );
    out
}

/// Writes a recording: the head when it is made, then a line per step.
///
/// Each line is written as soon as the step is recorded. Wrap a file in a `BufWriter` and the recording stays
/// readable if the program is killed: a cut last line is left out when the file is read.
pub struct Recorder<W: Write, I, S> {
    out: W,
    next: u64,
    rows: PhantomData<fn(&I, &S)>,
}

impl<W: Write, I: Row, S: Row> Recorder<W, I, S> {
    /// Writes the version, the column header and the `start` row: the state before the first step.
    pub fn new(mut out: W, start: &S) -> io::Result<Self> {
        let empty = vec![String::new(); I::COLUMNS.len()];
        writeln!(out, "{VERSION}")?;
        writeln!(out, "{}", header::<I, S>())?;
        writeln!(out, "start,{}", [empty, fields(start)].concat().join(","))?;
        Ok(Self {
            out,
            next: 0,
            rows: PhantomData,
        })
    }

    /// Writes one step: the input it ran with and the state it left.
    pub fn record(&mut self, input: &I, after: &S) -> io::Result<()> {
        let line = [fields(input), fields(after)].concat().join(",");
        writeln!(self.out, "{},{line}", self.next)?;
        self.next += 1;
        Ok(())
    }

    /// The steps recorded so far.
    pub fn len(&self) -> u64 {
        self.next
    }

    pub fn is_empty(&self) -> bool {
        self.next == 0
    }

    /// Flushes and gives back the writer.
    pub fn finish(mut self) -> io::Result<W> {
        self.out.flush()?;
        Ok(self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A step's input: thrust on two axes.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Thrust(pub [f32; 2]);

    impl Row for Thrust {
        const COLUMNS: &'static [&'static str] = &["thrust_x", "thrust_y"];
        fn write(&self, out: &mut Vec<String>) {
            out.extend(self.0.iter().map(f32::to_string));
        }
        fn read(fields: &[&str]) -> Option<Self> {
            Some(Thrust([fields[0].parse().ok()?, fields[1].parse().ok()?]))
        }
    }

    /// The state checked after a step: position and velocity.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Ball {
        pub at: [f32; 2],
        pub v: [f32; 2],
    }

    impl Row for Ball {
        const COLUMNS: &'static [&'static str] = &["x", "y", "vx", "vy"];
        fn write(&self, out: &mut Vec<String>) {
            out.extend([self.at, self.v].concat().iter().map(f32::to_string));
        }
        fn read(f: &[&str]) -> Option<Self> {
            let n = |i: usize| f[i].parse::<f32>().ok();
            Some(Ball {
                at: [n(0)?, n(1)?],
                v: [n(2)?, n(3)?],
            })
        }
    }

    pub fn ball(x: f32, y: f32) -> Ball {
        Ball {
            at: [x, y],
            v: [1.5, 0.],
        }
    }

    #[test]
    fn a_recording_is_a_head_and_a_line_per_step() {
        let mut tape = Recorder::new(Vec::new(), &ball(0., 10.)).unwrap();
        assert!(tape.is_empty());
        tape.record(&Thrust([0., 0.]), &ball(0.025, 9.5)).unwrap();
        tape.record(&Thrust([0., 1.]), &ball(0.05, 9.25)).unwrap();
        assert_eq!(tape.len(), 2);
        let text = String::from_utf8(tape.finish().unwrap()).unwrap();
        assert_eq!(
            text,
            "steptape 1\n\
             step,thrust_x,thrust_y,x,y,vx,vy\n\
             start,,,0,10,1.5,0\n\
             0,0,0,0.025,9.5,1.5,0\n\
             1,0,1,0.05,9.25,1.5,0\n"
        );
    }
}
