//! Record the inputs of a fixed-step simulation, replay them, and find the step where it drifts.
//!
//! A simulation that steps at a fixed rate with the same inputs should end in the same state, to the bit. When it
//! doesn't, something read the clock, the network or an unseeded random number. steptape writes each step's input
//! and the state it left behind to a small CSV file, plays the inputs back, and reports the first step whose state
//! differs from the recording.
#![forbid(unsafe_code)]
