//! Record the inputs of a fixed-step simulation, replay them, and find the step where it drifts.
//!
//! A simulation that steps at a fixed rate with the same inputs should end in the same state, to the bit. When it
//! doesn't, something read the clock, the network or an unseeded random number. steptape writes each step's input
//! and the state it left behind to a small CSV file, plays the inputs back, and reports the first step whose state
//! differs from the recording.
//!
//! A falling body with a push as its input, recorded, read back and replayed:
//!
//! ```
//! use steptape::{Recorder, Replay, Row, Tape};
//!
//! /// The input: a push upwards, m/s².
//! #[derive(Clone, Copy)]
//! struct Push(f32);
//!
//! /// The state checked after each step: height and speed.
//! #[derive(Clone, Copy)]
//! struct Body {
//!     y: f32,
//!     vy: f32,
//! }
//!
//! impl Row for Push {
//!     const COLUMNS: &'static [&'static str] = &["push"];
//!     fn write(&self, out: &mut Vec<String>) {
//!         out.push(self.0.to_string());
//!     }
//!     fn read(f: &[&str]) -> Option<Self> {
//!         Some(Push(f[0].parse().ok()?))
//!     }
//! }
//!
//! impl Row for Body {
//!     const COLUMNS: &'static [&'static str] = &["y", "vy"];
//!     fn write(&self, out: &mut Vec<String>) {
//!         out.extend([self.y, self.vy].map(|n| n.to_string()));
//!     }
//!     fn read(f: &[&str]) -> Option<Self> {
//!         Some(Body { y: f[0].parse().ok()?, vy: f[1].parse().ok()? })
//!     }
//! }
//!
//! fn step(body: &mut Body, push: Push, gravity: f32) {
//!     body.vy += (push.0 - gravity) / 60.;
//!     body.y += body.vy / 60.;
//! }
//!
//! // Record 120 steps. Any `Write` will do; a program would use a `LineWriter` around a file.
//! let mut body = Body { y: 10., vy: 0. };
//! let mut tape = Recorder::new(Vec::new(), &body)?;
//! for i in 0..120 {
//!     let push = Push(if i < 30 { 15. } else { 0. });
//!     step(&mut body, push, 9.81);
//!     tape.record(&push, &body)?;
//! }
//! let file = String::from_utf8(tape.finish()?)?;
//!
//! // Replay with the same rules: no drift.
//! let mut replay = Replay::new(Tape::parse(&file)?);
//! let mut body = *replay.start();
//! replay.run(|&push| {
//!     step(&mut body, push, 9.81);
//!     body
//! });
//! assert!(replay.first_drift().is_none());
//!
//! // Replay where gravity changed: drift from the first step. Both columns differ; the report names the first.
//! let mut replay = Replay::new(Tape::parse(&file)?);
//! let mut body = *replay.start();
//! replay.run(|&push| {
//!     step(&mut body, push, 9.8);
//!     body
//! });
//! let drift = replay.first_drift().unwrap();
//! assert_eq!((drift.step, drift.column), (0, "y"));
//! println!("{replay}");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! The file is plain CSV, so it opens in a spreadsheet:
//!
//! ```text
//! steptape 1
//! step,thrust_x,thrust_y,x,y,vx,vy
//! start,,,0,5,1,0
//! 0,4,60,0.01777778,5.013942,1.0666667,0.83650005
//! 1,4,60,0.036666673,5.0418253,1.1333334,1.6730001
//! ```
//!
//! The first line names the format, the second the columns: the input's, then the state's. The `start` row holds
//! the state before the first step, and each numbered row holds a step's input and the state after it.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::io::{self, Write};
use std::marker::PhantomData;

/// The first line of every file. A file that starts with anything else is not read.
pub const FORMAT: &str = "steptape 1";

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
    /// The column names, in the order `write` pushes them. No commas or line breaks.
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
    for name in &columns {
        assert!(
            plain(name),
            "column name {name:?} has a comma or a line break"
        );
    }
    columns.join(",")
}

/// A field or column name that can go in a line as it is: no comma, no line break.
fn plain(field: &str) -> bool {
    !field.contains([',', '\n', '\r'])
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
    for (field, name) in out.iter().zip(R::COLUMNS) {
        assert!(
            plain(field),
            "field {name} = {field:?} has a comma or a line break"
        );
    }
    out
}

/// Writes a recording: the head when it is made, then a line per step.
///
/// Each line goes to the writer in one `write_all` as soon as the step is recorded. What reaches the disk when the
/// program is killed depends on the writer: wrap a file in a `LineWriter` and every recorded step is in the file; a
/// `BufWriter` is faster but loses the steps still in its buffer (up to 8 KiB). Either way the file stays readable:
/// a cut last line is left out when it is read.
///
/// # Panics
/// When a `Row` writes the wrong number of fields, or a field or column name with a comma or a line break: the file
/// could not be read back.
pub struct Recorder<W: Write, I, S> {
    out: W,
    next: u64,
    rows: PhantomData<fn(&I, &S)>,
}

/// Shows the writer and the steps recorded, without needing `Debug` on the rows.
impl<W: Write + std::fmt::Debug, I, S> std::fmt::Debug for Recorder<W, I, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Recorder")
            .field("out", &self.out)
            .field("steps", &self.next)
            .finish()
    }
}

impl<W: Write, I: Row, S: Row> Recorder<W, I, S> {
    /// Writes the version, the column header and the `start` row: the state before the first step.
    pub fn new(mut out: W, start: &S) -> io::Result<Self> {
        let empty = vec![String::new(); I::COLUMNS.len()];
        let start = [empty, fields(start)].concat().join(",");
        let head = format!("{FORMAT}\n{}\nstart,{start}\n", header::<I, S>());
        out.write_all(head.as_bytes())?;
        Ok(Self {
            out,
            next: 0,
            rows: PhantomData,
        })
    }

    /// Writes one step: the input it ran with and the state it left.
    pub fn record(&mut self, input: &I, after: &S) -> io::Result<()> {
        let fields = [fields(input), fields(after)].concat().join(",");
        let line = format!("{},{fields}\n", self.next);
        self.out.write_all(line.as_bytes())?;
        self.next += 1;
        Ok(())
    }

    /// Flushes the writer, so what was recorded so far is in the file.
    pub fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }

    /// The steps recorded so far.
    pub fn len(&self) -> u64 {
        self.next
    }

    /// No step recorded yet.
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
    /// The state before the first step.
    pub start: S,
    /// The recorded steps, in order.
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
    /// What is wrong with the line.
    pub reason: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.reason)
    }
}

impl std::error::Error for ParseError {}

impl<I: Row, S: Row> Tape<I, S> {
    /// Reads a recording. A last line without a newline is left out: the recorder ends every line with one, so a
    /// line without it was cut short when the program was killed, and its last number may be cut too. Any other
    /// line that cannot be read is an error that names it, and so is a step out of order: a lost line would shift
    /// every step after it.
    ///
    /// # Panics
    /// When a column name of `I` or `S` has a comma or a line break, as `Recorder` does.
    pub fn parse(text: &str) -> Result<Self, ParseError> {
        let error = |line: usize, reason: String| ParseError { line, reason };
        let text = &text[..text.rfind('\n').map_or(0, |end| end + 1)];
        // A spreadsheet that saves the file back may add a byte order mark, and commas to fill the first line.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut lines = text.lines().enumerate().map(|(i, l)| (i + 1, l));
        match lines.next().map(|(n, l)| (n, l.trim_end_matches(','))) {
            Some((_, FORMAT)) => {}
            Some((n, other)) => {
                return Err(error(
                    n,
                    format!("expected \"{FORMAT}\", found \"{other}\""),
                ));
            }
            None => {
                return Err(error(
                    1,
                    "no complete line (each line ends with a newline)".into(),
                ));
            }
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
        for &(n, line) in &rows {
            match read_step::<I, S>(line).map_err(|reason| error(n, reason))? {
                (index, step) if index == steps.len() as u64 => steps.push(step),
                (index, _) => {
                    return Err(error(
                        n,
                        format!("step {index}, expected step {}", steps.len()),
                    ));
                }
            }
        }
        Ok(Tape { start, steps })
    }
}

/// Reads a step line: its number and the step, or what is wrong with it.
fn read_step<I: Row, S: Row>(line: &str) -> Result<(u64, Step<I, S>), String> {
    let fields: Vec<&str> = line.split(',').collect();
    let want = 1 + I::COLUMNS.len() + S::COLUMNS.len();
    if fields.len() != want {
        return Err(format!("{} fields, expected {want}", fields.len()));
    }
    let index = fields[0]
        .parse()
        .map_err(|_| format!("step number \"{}\"", fields[0]))?;
    let (input, after) = fields[1..].split_at(I::COLUMNS.len());
    let step = Step {
        input: I::read(input)
            .ok_or_else(|| format!("cannot read the input ({})", input.join(",")))?,
        after: S::read(after)
            .ok_or_else(|| format!("cannot read the state ({})", after.join(",")))?,
    };
    Ok((index, step))
}

/// How far a replayed state is from the recorded one, for replays with a tolerance. Zero when they are the same.
///
/// For positions this is usually the distance in metres; it can be anything that grows with the difference. A replay
/// without a tolerance doesn't need it: it compares the fields `Row::write` gives, so it sees every bit.
pub trait Compare {
    /// How far `self` (replayed) is from `recorded`: 0 when they are the same, more the further apart.
    fn distance(&self, recorded: &Self) -> f64;
}

/// The first step that drifted, and what was off.
#[derive(Clone, Debug, PartialEq)]
pub struct Drift {
    /// Counted from 0, as in the file.
    pub step: u64,
    /// The first column whose field differs. With a tolerance this need not be the column that is far off: look at
    /// `distance` for how far the state is.
    pub column: &'static str,
    /// The field in the recording.
    pub recorded: String,
    /// The field the replay gave.
    pub replayed: String,
    /// `Compare::distance`, when the replay has a tolerance.
    pub distance: Option<f64>,
}

/// `Compare::distance` for a state type.
type Distance<S> = fn(&S, &S) -> f64;

/// Plays a recording back step by step and compares each replayed state with the recorded one.
///
/// Set your simulation to `start()`, then either hand `run` a closure that steps it, or drive it yourself from your
/// own loop with `next_input` and `check`. Print the replay for a report.
///
/// A step drifted when any field of its state differs from the recording, to the last bit. With a `tolerance`, it
/// drifted when `Compare::distance` is above the tolerance (or NaN).
#[derive(Clone, Debug)]
pub struct Replay<I, S> {
    tape: Tape<I, S>,
    /// The tolerance and the distance it applies to.
    tolerance: Option<(f64, Distance<S>)>,
    /// The steps given so far.
    given: usize,
    /// The step given last is still to be checked.
    unchecked: bool,
    first_drift: Option<Drift>,
    /// The largest distance so far, with a tolerance. NaN counts as infinite.
    worst: f64,
}

impl<I, S: Row> Replay<I, S> {
    /// A replay that counts any difference as drift.
    pub fn new(tape: Tape<I, S>) -> Self {
        Self {
            tape,
            tolerance: None,
            given: 0,
            unchecked: false,
            first_drift: None,
            worst: 0.,
        }
    }

    /// The state before the first step. Put your simulation here before replaying.
    pub fn start(&self) -> &S {
        &self.tape.start
    }

    /// The next step's input, or `None` when the recording is over.
    ///
    /// # Panics
    /// If the step given last was not checked: that step would go unchecked.
    pub fn next_input(&mut self) -> Option<&I> {
        assert!(
            !self.unchecked,
            "step {} was not checked: call check before the next input",
            self.given - 1
        );
        let step = self.tape.steps.get(self.given)?;
        self.given += 1;
        self.unchecked = true;
        Some(&step.input)
    }

    /// Compares the state the step just given left with the recorded one. True when the step drifted.
    ///
    /// # Panics
    /// If no step was given since the last check, or when `Row::write` gives the wrong number of fields or a field
    /// with a comma or a line break.
    pub fn check(&mut self, state: &S) -> bool {
        assert!(
            std::mem::take(&mut self.unchecked),
            "check without a step: call next_input first"
        );
        let recorded = &self.tape.steps[self.given - 1].after;
        let replayed = fields(state);
        let Some((i, field)) = fields(recorded)
            .into_iter()
            .enumerate()
            .find(|(i, f)| *f != replayed[*i])
        else {
            return false;
        };
        let distance = match self.tolerance {
            None => None,
            Some((tolerance, distance)) => {
                let d = distance(state, recorded);
                self.worst = self.worst.max(if d.is_nan() { f64::INFINITY } else { d });
                if d <= tolerance {
                    return false;
                }
                Some(d)
            }
        };
        if self.first_drift.is_none() {
            self.first_drift = Some(Drift {
                step: self.given as u64 - 1,
                column: S::COLUMNS[i],
                recorded: field,
                replayed: replayed[i].clone(),
                distance,
            });
        }
        true
    }

    /// Plays the rest of the recording: `step` runs your simulation one step with the input and returns the state
    /// it left.
    ///
    /// # Panics
    /// As `check` does.
    pub fn run(&mut self, mut step: impl FnMut(&I) -> S) -> &Self {
        while let Some(input) = self.next_input() {
            let state = step(input);
            self.check(&state);
        }
        self
    }

    /// The first step that drifted, if any did.
    pub fn first_drift(&self) -> Option<&Drift> {
        self.first_drift.as_ref()
    }

    /// The largest `Compare::distance` of any step, with a tolerance. NaN counts as infinite.
    pub fn worst(&self) -> Option<f64> {
        self.tolerance.map(|_| self.worst)
    }

    /// The steps replayed so far.
    pub fn replayed(&self) -> u64 {
        self.given as u64
    }

    /// The steps in the recording.
    pub fn len(&self) -> u64 {
        self.tape.steps.len() as u64
    }

    /// The recording has no steps.
    pub fn is_empty(&self) -> bool {
        self.tape.steps.is_empty()
    }
}

impl<I, S: Row + Compare> Replay<I, S> {
    /// A distance up to this is not drift. Use it when exact replays are more than you need, for example when
    /// recordings move between machines whose floats differ.
    ///
    /// # Panics
    /// If the tolerance is negative or NaN.
    pub fn tolerance(mut self, tolerance: f64) -> Self {
        assert!(tolerance >= 0., "tolerance {tolerance} is not 0 or more");
        self.tolerance = Some((tolerance, S::distance));
        self
    }
}

/// The report: how much was replayed and where it drifted.
///
/// ```text
/// replayed 600 of 600 steps
/// DRIFT from step 105: vy is 9.094255 here, 9.0647955 recorded
/// ```
impl<I, S: Row> std::fmt::Display for Replay<I, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "replayed {} of {} steps", self.given, self.len())?;
        match &self.first_drift {
            None => write!(f, "no drift")?,
            Some(d) => {
                write!(f, "DRIFT from step {}: ", d.step)?;
                if let Some(distance) = d.distance {
                    write!(f, "{distance:.3e} off; first difference: ")?;
                }
                write!(
                    f,
                    "{} is {} here, {} recorded",
                    d.column, d.replayed, d.recorded
                )?;
            }
        }
        if let Some((tolerance, _)) = self.tolerance {
            write!(f, " (worst {:.3e}, tolerance {tolerance:e})", self.worst)?;
        }
        Ok(())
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

    struct Label(&'static str);

    impl Row for Label {
        const COLUMNS: &'static [&'static str] = &["label"];
        fn write(&self, out: &mut Vec<String>) {
            out.push(self.0.into());
        }
        fn read(fields: &[&str]) -> Option<Self> {
            Some(Label(fields[0].to_string().leak()))
        }
    }

    #[test]
    #[should_panic(expected = "field label = \"a,b\" has a comma")]
    fn a_field_with_a_comma_is_refused() {
        let mut tape = Recorder::new(Vec::new(), &ball(0., 0.)).unwrap();
        tape.record(&Label("a,b"), &ball(0., 0.)).unwrap();
    }

    struct BadName;

    impl Row for BadName {
        const COLUMNS: &'static [&'static str] = &["x\ny"];
        fn write(&self, out: &mut Vec<String>) {
            out.push("1".into());
        }
        fn read(_: &[&str]) -> Option<Self> {
            Some(BadName)
        }
    }

    #[test]
    #[should_panic(expected = "column name \"x\\ny\" has a comma or a line break")]
    fn a_column_name_with_a_line_break_is_refused() {
        let _ = Recorder::<_, BadName, Ball>::new(Vec::new(), &ball(0., 0.));
    }

    /// Counts the writes it gets.
    #[derive(Default)]
    struct Writes(Vec<Vec<u8>>);

    impl Write for Writes {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.push(buf.to_vec());
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A line is never split over two writes, so a kill can't leave half a line before a whole one.
    #[test]
    fn a_recorder_shows_its_steps() {
        let mut tape = Recorder::new(Vec::new(), &ball(0., 10.)).unwrap();
        tape.record(&Thrust([0., 1.]), &ball(0.05, 9.25)).unwrap();
        assert!(format!("{tape:?}").ends_with("steps: 1 }"));
    }

    #[test]
    fn each_step_is_one_write() {
        let mut tape = Recorder::new(Writes::default(), &ball(0., 10.)).unwrap();
        tape.record(&Thrust([0., 1.]), &ball(0.05, 9.25)).unwrap();
        let writes = tape.finish().unwrap().0;
        assert_eq!(writes.len(), 2);
        assert_eq!(writes[1], b"0,0,1,0.05,9.25,1.5,0\n");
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

    /// A cut that falls inside the last number still parses, so every unfinished line is left out.
    #[test]
    fn a_last_line_without_a_newline_is_left_out() {
        let last = Ball {
            at: [3., 4.],
            v: [1.5, 0.25],
        };
        let whole = recording(&[(Thrust([0.; 2]), ball(1., 2.)), (Thrust([0.; 2]), last)]);
        let in_a_number = &whole[..whole.len() - 2];
        assert!(in_a_number.ends_with(",0.2"));
        assert_eq!(
            Tape::<Thrust, Ball>::parse(in_a_number)
                .unwrap()
                .steps
                .len(),
            1
        );
        let in_the_start_row = &whole[..whole.find("start,,,0,10").unwrap() + 11];
        assert_eq!(
            Tape::<Thrust, Ball>::parse(in_the_start_row)
                .unwrap_err()
                .to_string(),
            "line 3: no start row"
        );
    }

    /// How a spreadsheet saves it back: a byte order mark, commas to fill the first line, CRLF line ends.
    #[test]
    fn a_file_saved_by_a_spreadsheet_reads() {
        let whole = recording(&[(Thrust([0.5; 2]), ball(1., 2.))]);
        let saved = format!(
            "\u{feff}{}",
            whole
                .replacen("steptape 1", "steptape 1,,,,,,", 1)
                .replace('\n', "\r\n")
        );
        assert_eq!(Tape::<Thrust, Ball>::parse(&saved), Tape::parse(&whole));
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
        assert_eq!(
            parse(""),
            "line 1: no complete line (each line ends with a newline)"
        );
        assert_eq!(parse("steptape 1"), parse(""));
        assert!(parse("seconds,fps\n").starts_with("line 1: expected \"steptape 1\""));
        assert!(parse(&whole.replace("vy", "speed")).starts_with("line 2: expected the header"));
        assert_eq!(
            parse(&whole.replace("start,", "begin,")),
            "line 3: expected the start row"
        );
        assert_eq!(
            parse(&whole.replace("\n0,0,", "\n0,x,")),
            "line 4: cannot read the input (x,0)"
        );
        assert_eq!(
            parse(&whole.replace("\n0,0,", "\n0,")),
            "line 4: 6 fields, expected 7"
        );
        assert_eq!(
            parse(&whole.replace("\n0,0,", "\nzero,0,")),
            "line 4: step number \"zero\""
        );
        assert_eq!(
            parse(&whole.replace("\n1,", "\n2,")),
            "line 5: step 2, expected step 1"
        );
    }

    impl Compare for Ball {
        fn distance(&self, recorded: &Self) -> f64 {
            let (dx, dy) = (self.at[0] - recorded.at[0], self.at[1] - recorded.at[1]);
            f64::from(dx.hypot(dy))
        }
    }

    /// A ball falling with the thrust it is given, bouncing on a floor at `floor`.
    fn step(ball: &mut Ball, thrust: &Thrust, floor: f32) {
        const DT: f32 = 1. / 60.;
        ball.v[0] += thrust.0[0] * DT;
        ball.v[1] += (thrust.0[1] - 9.81) * DT;
        ball.at[0] += ball.v[0] * DT;
        ball.at[1] += ball.v[1] * DT;
        if ball.at[1] < floor {
            ball.at[1] = floor;
            ball.v[1] = -ball.v[1] * 0.8;
        }
    }

    /// Records 300 steps of the ball on a floor at 0.
    fn session() -> String {
        let mut b = ball(0., 10.);
        let mut tape = Recorder::new(Vec::new(), &b).unwrap();
        for i in 0..300 {
            let thrust = Thrust([(i as f32 * 0.1).sin(), if i % 50 < 5 { 30. } else { 0. }]);
            step(&mut b, &thrust, 0.);
            tape.record(&thrust, &b).unwrap();
        }
        String::from_utf8(tape.finish().unwrap()).unwrap()
    }

    fn replay_on(floor: f32) -> Replay<Thrust, Ball> {
        let mut replay = Replay::new(Tape::parse(&session()).unwrap());
        let mut b = *replay.start();
        replay.run(|thrust| {
            step(&mut b, thrust, floor);
            b
        });
        replay
    }

    #[test]
    fn the_same_rules_replay_to_the_bit() {
        let replay = replay_on(0.);
        assert_eq!(replay.replayed(), 300);
        assert_eq!(replay.first_drift(), None);
        assert_eq!(replay.worst(), None);
        assert_eq!(replay.to_string(), "replayed 300 of 300 steps\nno drift");
    }

    #[test]
    fn other_rules_drift_from_the_step_they_differ() {
        let replay = replay_on(0.5);
        let drift = replay.first_drift().expect("a higher floor drifts");
        // The ball first goes below 0.5 a few steps before it reaches the floor at 0.
        let first_bounce = Tape::<Thrust, Ball>::parse(&session())
            .unwrap()
            .steps
            .iter()
            .position(|s| s.after.at[1] < 0.5)
            .unwrap() as u64;
        assert_eq!(drift.step, first_bounce);
        assert_eq!(drift.column, "y");
        assert_eq!(drift.replayed, "0.5");
        assert_eq!(drift.distance, None);
        let report = replay.to_string();
        assert!(
            report.contains(&format!("DRIFT from step {first_bounce}: y is 0.5 here, ")),
            "{report}"
        );
    }

    #[test]
    fn a_tolerance_lets_small_differences_pass() {
        let mut replay = Replay::new(Tape::parse(&session()).unwrap()).tolerance(0.01);
        let mut b = *replay.start();
        replay.run(|thrust| {
            step(&mut b, thrust, 0.);
            // Reported a millimetre off, every step.
            Ball {
                at: [b.at[0] + 0.001, b.at[1]],
                ..b
            }
        });
        assert_eq!(replay.first_drift(), None);
        assert!(replay.worst().unwrap() > 0.);
        assert!(
            replay
                .to_string()
                .ends_with("no drift (worst 1.000e-3, tolerance 1e-2)"),
            "{replay}"
        );
    }

    /// With a tolerance, the report gives the distance, since the first column that differs may only be off a bit.
    #[test]
    fn a_tolerance_report_gives_the_distance() {
        let mut replay = Replay::new(Tape::parse(&session()).unwrap()).tolerance(0.01);
        let mut b = *replay.start();
        replay.run(|thrust| {
            step(&mut b, thrust, 0.);
            Ball {
                at: [b.at[0] + 1e-6, b.at[1] + 5.],
                ..b
            }
        });
        let report = replay.to_string();
        assert!(
            report.contains("DRIFT from step 0: 5.000e0 off; first difference: x is "),
            "{report}"
        );
        assert_eq!(replay.first_drift().unwrap().column, "x");
    }

    /// A state the exact compare sees but a distance on position alone does not: only the velocity is off.
    #[test]
    fn exact_replays_see_every_field() {
        let mut replay = Replay::new(Tape::parse(&session()).unwrap());
        let mut b = *replay.start();
        replay.run(|thrust| {
            step(&mut b, thrust, 0.);
            Ball {
                v: [b.v[0], b.v[1] + 1e-6],
                ..b
            }
        });
        let drift = replay.first_drift().unwrap();
        assert_eq!((drift.step, drift.column), (0, "vy"));
    }

    #[test]
    fn a_nan_is_drift_with_or_without_a_tolerance() {
        let nan_from = |replay: Replay<Thrust, Ball>| {
            let mut replay = replay;
            let mut b = *replay.start();
            let mut i = 0;
            replay.run(|thrust| {
                step(&mut b, thrust, 0.);
                i += 1;
                if i > 10 {
                    Ball {
                        at: [f32::NAN, b.at[1]],
                        ..b
                    }
                } else {
                    b
                }
            });
            replay
        };
        let exact = nan_from(Replay::new(Tape::parse(&session()).unwrap()));
        assert_eq!(exact.first_drift().unwrap().replayed, "NaN");
        let loose = nan_from(Replay::new(Tape::parse(&session()).unwrap()).tolerance(1.));
        assert_eq!(loose.first_drift().unwrap().step, 10);
        assert_eq!(loose.worst(), Some(f64::INFINITY));
    }

    #[test]
    #[should_panic(expected = "tolerance NaN is not 0 or more")]
    fn a_nan_tolerance_is_refused() {
        let _ = Replay::new(Tape::<Thrust, Ball>::parse(&session()).unwrap()).tolerance(f64::NAN);
    }

    #[test]
    fn a_loop_can_drive_the_replay() {
        let mut replay = Replay::<Thrust, Ball>::new(Tape::parse(&session()).unwrap());
        let mut b = *replay.start();
        let mut steps = 0;
        while let Some(&thrust) = replay.next_input() {
            step(&mut b, &thrust, 0.);
            assert!(!replay.check(&b));
            steps += 1;
        }
        assert_eq!(steps, 300);
    }

    #[test]
    #[should_panic(expected = "step 0 was not checked")]
    fn every_step_is_checked() {
        let mut replay = Replay::new(Tape::<Thrust, Ball>::parse(&session()).unwrap());
        replay.next_input();
        replay.next_input();
    }

    #[test]
    #[should_panic(expected = "check without a step")]
    fn a_check_needs_a_step() {
        Replay::new(Tape::<Thrust, Ball>::parse(&session()).unwrap()).check(&ball(0., 0.));
    }
}
