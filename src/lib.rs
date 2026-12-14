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

/// A recording read back: the state before the first step, then each step.
#[derive(Clone, Debug, PartialEq)]
pub struct Tape<I, S> {
    pub start: S,
    pub steps: Vec<Step<I, S>>,
}

/// One recorded step.
#[derive(Clone, Debug, PartialEq)]
pub struct Step<I, S> {
    /// The input the step ran with.
    pub input: I,
    /// The state the step left.
    pub after: S,
}

/// A line that could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    /// Counted from 1, as an editor shows it.
    pub line: usize,
    pub reason: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.reason)
    }
}

impl std::error::Error for ParseError {}

impl<I: Row, S: Row> Tape<I, S> {
    /// Reads a recording. A last line cut short (the program was killed while writing it) is left out. Any other
    /// line that cannot be read is an error that names it, and so is a step out of order: a lost line would shift
    /// every step after it.
    pub fn parse(text: &str) -> Result<Self, ParseError> {
        let error = |line: usize, reason: String| ParseError { line, reason };
        let mut lines = text.lines().enumerate().map(|(i, l)| (i + 1, l));
        match lines.next() {
            Some((_, VERSION)) => {}
            Some((n, other)) => {
                return Err(error(
                    n,
                    format!("expected \"{VERSION}\", found \"{other}\""),
                ));
            }
            None => return Err(error(1, "the file is empty".into())),
        }
        let want = header::<I, S>();
        match lines.next() {
            Some((_, h)) if h == want => {}
            Some((n, h)) => {
                return Err(error(
                    n,
                    format!("expected the header \"{want}\", found \"{h}\""),
                ));
            }
            None => return Err(error(2, "no column header".into())),
        }
        let inputs = I::COLUMNS.len();
        let start = match lines.next() {
            Some((n, line)) => match line.split(',').collect::<Vec<_>>().as_slice() {
                ["start", rest @ ..] if rest.len() == inputs + S::COLUMNS.len() => {
                    S::read(&rest[inputs..])
                        .ok_or_else(|| error(n, "cannot read the start state".into()))?
                }
                _ => return Err(error(n, "expected the start row".into())),
            },
            None => return Err(error(3, "no start row".into())),
        };
        let rows: Vec<(usize, &str)> = lines.filter(|(_, l)| !l.is_empty()).collect();
        let mut steps = Vec::with_capacity(rows.len());
        for (k, &(n, line)) in rows.iter().enumerate() {
            let cut = k + 1 == rows.len() && !text.ends_with('\n');
            match read_step::<I, S>(line) {
                Some((index, step)) if index == steps.len() as u64 => steps.push(step),
                Some((index, _)) => {
                    return Err(error(
                        n,
                        format!("step {index}, expected step {}", steps.len()),
                    ));
                }
                None if cut => {}
                None => return Err(error(n, "cannot read the step".into())),
            }
        }
        Ok(Tape { start, steps })
    }
}

/// Reads a step line: its number and the step.
fn read_step<I: Row, S: Row>(line: &str) -> Option<(u64, Step<I, S>)> {
    let fields: Vec<&str> = line.split(',').collect();
    let (index, rest) = fields.split_first()?;
    if rest.len() != I::COLUMNS.len() + S::COLUMNS.len() {
        return None;
    }
    let (input, after) = rest.split_at(I::COLUMNS.len());
    let step = Step {
        input: I::read(input)?,
        after: S::read(after)?,
    };
    Some((index.parse().ok()?, step))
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

    fn recording(steps: &[(Thrust, Ball)]) -> String {
        let mut tape = Recorder::new(Vec::new(), &ball(0., 10.)).unwrap();
        for (input, after) in steps {
            tape.record(input, after).unwrap();
        }
        String::from_utf8(tape.finish().unwrap()).unwrap()
    }

    /// Every number reads back to the same bits, the awkward ones too.
    #[test]
    fn a_recording_reads_back_exactly() {
        let steps = [
            (Thrust([0.1, 1. / 3.]), ball(1.0e-7, 20.25)),
            (Thrust([-0.0, f32::MIN_POSITIVE]), ball(1e30, -3.1)),
            (Thrust([std::f32::consts::PI, 0.]), ball(f32::MAX, 0.)),
        ];
        let tape = Tape::<Thrust, Ball>::parse(&recording(&steps)).unwrap();
        assert_eq!(tape.start, ball(0., 10.));
        assert_eq!(tape.steps.len(), 3);
        for (read, (input, after)) in tape.steps.iter().zip(&steps) {
            assert_eq!(read.input.0.map(f32::to_bits), input.0.map(f32::to_bits));
            assert_eq!(read.after, *after);
        }
    }

    #[test]
    fn a_cut_last_line_is_left_out() {
        let whole = recording(&[
            (Thrust([0.; 2]), ball(1., 2.)),
            (Thrust([0.; 2]), ball(3., 4.)),
        ]);
        let cut = &whole[..whole.len() - 5];
        assert_eq!(Tape::<Thrust, Ball>::parse(cut).unwrap().steps.len(), 1);
    }

    #[test]
    fn bad_lines_are_errors_that_name_the_line() {
        let parse = |text: &str| Tape::<Thrust, Ball>::parse(text).unwrap_err().to_string();
        let whole = recording(&[
            (Thrust([0.; 2]), ball(1., 2.)),
            (Thrust([0.; 2]), ball(3., 4.)),
        ]);
        assert_eq!(parse(""), "line 1: the file is empty");
        assert!(parse("seconds,fps\n").starts_with("line 1: expected \"steptape 1\""));
        assert!(parse(&whole.replace("vy", "speed")).starts_with("line 2: expected the header"));
        assert_eq!(
            parse(&whole.replace("start,", "begin,")),
            "line 3: expected the start row"
        );
        assert_eq!(
            parse(&whole.replace("\n0,0,", "\n0,x,")),
            "line 4: cannot read the step"
        );
        assert_eq!(
            parse(&whole.replace("\n1,", "\n2,")),
            "line 5: step 2, expected step 1"
        );
    }
}
